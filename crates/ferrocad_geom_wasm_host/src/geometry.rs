//! `GeometryBackend` over a `ferrocad:geometry@0.1.0` component.
//!
//! This is the generic host: it names no kernel and depends on no OCCT crate.
//! It wires the Slice 1 WIT surface (`make_box`, `save_shape`, `load_shape`,
//! `fillet`, `fuse`, `place`, `moved`, `transform_geometry`, `bounds`,
//! `mass_properties`, `shape_tolerance`, `is_edge_degenerate`,
//! `tessellate_binary`, `elements`, `resolve`, `capabilities`) and leaves every
//! other trait method to its `UnsupportedOperation` default.
//!
//! ## Deferred drops
//!
//! `GeometryBackend` hands out [`Shape`] values that can be cloned and dropped
//! from any thread. A drop must not block on the host's store lock (a shape can
//! be dropped while a call holds it, and the store cannot be touched from the
//! dropping thread anyway). [`HostShape`] therefore only pushes its lease onto
//! [`DropQueue`]; [`WasmGeometryHost::call`] drains the queue at the start of
//! the next call, skipping any lease whose generation is no longer current so a
//! pre-retire id cannot release a resource in the respawned instance.
//!
//! ## `elements`
//!
//! Slice 1 has no resource fanout: `elements` returns names only. This host
//! represents each name as a lightweight sub-shape view (parent lease + name)
//! rather than resolving every name into a resource, so `elements` is one call.
//! `is_degenerate` understands the view; operations that need an owned resource
//! reject it with [`Error::SubShape`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use wasmtime::component::{Component, Linker, ResourceAny};
use wasmtime::{Engine, Store};

use ferrocad_geom::{
    Capabilities, ElementKind, ElementRef, GeometryBackend, History, MassProperties, OpResult,
    Shape, Tessellation, TessellationOptions, unsupported,
};
use ferrocad_types::{Matrix4, Placement, Vector3};

use crate::{Error, engine, load};

wasmtime::component::bindgen!({
    path: "../ferrocad_geom_wit/wit",
    world: "geometry-kernel",
});

pub use self::exports::ferrocad::geometry::types::{
    Bounds as WitBounds, CapabilitySet, ElementKind as WitElementKind, Error as GuestError,
    InvalidError, InvalidReason, MassProperties as WitMassProperties, Mat4x4 as WitMat4x4,
    Placement as WitPlacement, Rotation as WitRotation,
    TessellationOptions as WitTessellationOptions, Vec3 as WitVec3,
};

/// A host-side handle to a guest resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeLease {
    /// Names the host instance.
    pub token: u64,
    /// Names the guest instance.
    pub generation: u64,
    /// The host's resource-map id.
    pub id: u32,
}

/// Leases dropped by `Shape` values, drained at the start of the next call.
#[derive(Default)]
struct DropQueue {
    pending: Mutex<Vec<ShapeLease>>,
}

impl DropQueue {
    fn push(&self, lease: ShapeLease) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(lease);
    }

    fn drain(&self) -> Vec<ShapeLease> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Where a sub-shape handle came from: its parent and the element name.
#[derive(Clone, Debug)]
struct Origin {
    parent: ShapeLease,
    name: String,
}

/// The last-drop guard for one owned resource.
///
/// `Shape` is cheaply cloneable, so the lease must be released only when the
/// final clone goes away. Every clone shares this `Arc`; its `Drop` pushes the
/// lease onto the queue without touching the store.
struct LeaseHandle {
    lease: ShapeLease,
    drops: Arc<DropQueue>,
}

impl Drop for LeaseHandle {
    fn drop(&mut self) {
        self.drops.push(self.lease);
    }
}

/// The payload behind a `ferrocad_geom::Shape`.
#[derive(Clone)]
struct HostShape {
    kind: ShapeKind,
}

#[derive(Clone)]
enum ShapeKind {
    /// An owned guest resource, optionally resolved from a named element.
    Owned {
        handle: Arc<LeaseHandle>,
        origin: Option<Origin>,
    },
    /// A named element of `parent`; it owns no guest resource.
    Sub { parent: ShapeLease, name: String },
}

impl HostShape {
    fn owned(lease: ShapeLease, origin: Option<Origin>, drops: Arc<DropQueue>) -> Self {
        Self {
            kind: ShapeKind::Owned {
                handle: Arc::new(LeaseHandle { lease, drops }),
                origin,
            },
        }
    }

    fn sub(parent: ShapeLease, name: impl Into<String>) -> Self {
        Self {
            kind: ShapeKind::Sub {
                parent,
                name: name.into(),
            },
        }
    }
}

struct Live {
    store: Store<()>,
    world: GeometryKernel,
    generation: u64,
    next: u32,
    shapes: HashMap<u32, ResourceAny>,
}

struct Inner {
    token: u64,
    engine: Engine,
    component: Component,
    linker: Linker<()>,
    live: Option<Live>,
    generation: u64,
    drops: Arc<DropQueue>,
    cancel: Arc<CallState>,
    /// Read by the host without a channel round trip.
    generation_mirror: Arc<AtomicU64>,
    live_mirror: Arc<AtomicBool>,
}

/// The cancellation state for the one in-flight call.
#[derive(Default)]
struct CallState {
    in_flight: AtomicBool,
    cancelled: AtomicBool,
}

impl CallState {
    /// Arm the epoch deadline and mark a call in flight. The deadline is reset
    /// relative to the engine's *current* epoch, so an earlier cancel cannot
    /// leak into this call.
    fn begin(&self, live: &mut Live) {
        self.cancelled.store(false, Ordering::SeqCst);
        live.store.set_epoch_deadline(1);
        self.in_flight.store(true, Ordering::SeqCst);
    }

    /// Mark the call finished and return whether a cancel targeted it.
    fn finish(&self) -> bool {
        self.in_flight.store(false, Ordering::SeqCst);
        self.cancelled.swap(false, Ordering::SeqCst)
    }

    /// Interrupt the in-flight call, if any. An idle cancel is a no-op and
    /// cannot affect the next call.
    fn cancel(&self, engine: &Engine) -> bool {
        if !self.in_flight.load(Ordering::SeqCst) {
            return false;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        engine.increment_epoch();
        true
    }
}

/// One worker job; the reply travels through a per-call channel the closure owns.
type Job = Box<dyn FnOnce(&mut Inner) + Send>;

/// A `GeometryBackend` over any `ferrocad:geometry@0.1.0` component.
///
/// The store lives on a dedicated worker thread: every call is a job on a
/// channel, and `cancel()` interrupts the in-flight guest through Wasmtime's
/// epoch mechanism. Dropping the host closes the channel (and interrupts a
/// spinning call) before joining the worker.
pub struct WasmGeometryHost {
    sender: Mutex<Option<Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    engine: Engine,
    cancel: Arc<CallState>,
    generation: Arc<AtomicU64>,
    live: Arc<AtomicBool>,
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// An error raised inside a call closure: either the guest's WIT `error` or a
/// host-side lease failure. A `wasmtime::Error` from the call itself is a trap
/// and retires the store (unless it is an epoch cancellation).
enum CallError {
    Guest(GuestError),
    Host(Error),
}

/// Look a lease up, returning the host error through the call's inner result so
/// it does not look like a trap.
macro_rules! lookup_or_return {
    ($live:expr, $token:expr, $generation:expr, $lease:expr) => {
        match lookup($live, $token, $generation, $lease) {
            Ok(resource) => resource,
            Err(error) => return Ok(Err(CallError::Host(error))),
        }
    };
}

/// Move `inner` onto a dedicated thread and return its job channel + handle.
fn spawn_worker(mut inner: Inner) -> (Sender<Job>, JoinHandle<()>) {
    let (sender, receiver) = mpsc::channel::<Job>();
    let worker = std::thread::Builder::new()
        .name("ferrocad-geom-wasm".to_string())
        .spawn(move || {
            while let Ok(job) = receiver.recv() {
                job(&mut inner);
            }
        })
        .expect("spawn the geometry worker thread");
    (sender, worker)
}

impl WasmGeometryHost {
    /// The engine configuration shared by every host in this crate.
    ///
    /// Use it with [`Component::from_binary`] to compile once for many hosts.
    /// Epoch interruption must be enabled at compile time for `cancel()` to
    /// work, so a component compiled with a different engine is not cancellable.
    pub fn engine() -> Result<Engine, Error> {
        crate::engine()
    }

    /// Build a host over an already-compiled component.
    ///
    /// Compiling is the expensive step for a large kernel; a caller that
    /// instantiates several hosts (tests, workers) can compile once and clone
    /// the `Component` and `Engine`, which are cheap to clone.
    pub fn from_component(engine: Engine, component: Component) -> Self {
        let generation = Arc::new(AtomicU64::new(1));
        let live = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(CallState::default());
        let inner = Inner {
            token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
            engine: engine.clone(),
            component,
            linker: Linker::new(&engine),
            live: None,
            generation: 1,
            drops: Arc::new(DropQueue::default()),
            cancel: Arc::clone(&cancel),
            generation_mirror: Arc::clone(&generation),
            live_mirror: Arc::clone(&live),
        };
        let (sender, worker) = spawn_worker(inner);
        Self {
            sender: Mutex::new(Some(sender)),
            worker: Mutex::new(Some(worker)),
            engine,
            cancel,
            generation,
            live,
        }
    }

    /// Load a geometry component. The guest instance is created lazily.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let engine = engine()?;
        let component = Component::from_binary(&engine, bytes).map_err(load)?;
        Ok(Self::from_component(engine, component))
    }

    /// Check that `shape` belongs to this host and its current generation.
    ///
    /// The `GeometryBackend` methods report a foreign or stale handle through
    /// their `Option`/empty results; this exposes the reason for diagnostics and
    /// tests.
    pub fn validate(&self, shape: &Shape) -> Result<(), Error> {
        let lease = owned(shape)?;
        self.submit(move |inner| inner.validate(lease))?
    }

    /// Owned handles for the elements of `kind` (the WIT `sub-shapes` fanout).
    ///
    /// `GeometryBackend::elements` names the same sub-shapes; this creates one
    /// guest resource per element, which is the cost the fanout comparison
    /// measures. The resources are released when these `Shape` values drop.
    pub fn sub_shapes(&self, shape: &Shape, kind: ElementKind) -> Result<Vec<Shape>, Error> {
        let lease = owned(shape)?;
        let kind = to_wit_element_kind(kind);
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_sub_shapes(&mut live.store, resource, kind)?;
            Ok(result.map_err(CallError::Guest).map(|resources| {
                resources
                    .into_iter()
                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))
                    .collect()
            }))
        })
    }

    /// The current instance generation. Increments when a trap retires it.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Whether an instance is currently running.
    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }

    /// Interrupt the in-flight guest call through Wasmtime's epoch mechanism.
    ///
    /// Returns whether a call was in flight. A cancel while the worker is idle
    /// is a no-op, so it cannot kill the next call.
    pub fn cancel(&self) -> bool {
        self.cancel.cancel(&self.engine)
    }

    /// Round-trip the worker channel without touching the guest. Used by the
    /// handoff benchmark to isolate the mpsc + reply cost.
    pub fn ping(&self) -> Result<(), Error> {
        self.submit(|_| ())
    }

    /// Send one job to the worker and block for its reply.
    fn submit<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut Inner) -> T + Send + 'static,
    ) -> Result<T, Error> {
        let (reply, wait) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |inner| {
            let _ = reply.send(run(inner));
        });
        {
            let sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
            sender
                .as_ref()
                .ok_or(Error::Closed)?
                .send(job)
                .map_err(|_| Error::Closed)?;
        }
        wait.recv().map_err(|_| Error::Closed)
    }

    /// Run `run` against a live instance on the worker thread.
    fn call<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut Inner) -> wasmtime::Result<T> + Send + 'static,
    ) -> Result<T, Error> {
        self.submit(move |inner| inner.call(run))?
    }

    /// Run a call whose WIT result is itself fallible, mapping the guest's
    /// `error` variant onto [`Error::Guest`].
    fn guest<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut Inner) -> wasmtime::Result<Result<T, CallError>> + Send + 'static,
    ) -> Result<T, Error> {
        self.submit(move |inner| inner.guest(run))?
    }
}

impl Drop for WasmGeometryHost {
    fn drop(&mut self) {
        // A spinning guest would make the join hang; interrupt it first.
        let _ = self.cancel.cancel(&self.engine);
        let sender = {
            let mut guard = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
            guard.take()
        };
        drop(sender);
        if let Some(worker) = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = worker.join();
        }
    }
}

impl Inner {
    fn ensure_live(&mut self) -> Result<(), Error> {
        if self.live.is_some() {
            return Ok(());
        }
        let mut store = Store::new(&self.engine, ());
        // Epochs are on: arm a deadline before any guest code (including
        // instantiation) runs.
        store.set_epoch_deadline(1);
        let world =
            GeometryKernel::instantiate(&mut store, &self.component, &self.linker).map_err(load)?;
        self.live = Some(Live {
            store,
            world,
            generation: self.generation,
            next: 1,
            shapes: HashMap::new(),
        });
        self.live_mirror.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn retire(&mut self) {
        self.live = None;
        self.generation = self.generation.wrapping_add(1);
        self.generation_mirror
            .store(self.generation, Ordering::SeqCst);
        self.live_mirror.store(false, Ordering::SeqCst);
    }

    /// Run `run` against a live instance, draining deferred drops first. A
    /// `wasmtime::Error` traps the instance: the store is retired and the next
    /// call respawns one. An epoch trap while a cancel was requested becomes
    /// [`Error::Cancelled`].
    fn call<T>(&mut self, run: impl FnOnce(&mut Inner) -> wasmtime::Result<T>) -> Result<T, Error> {
        self.drain_drops();
        self.ensure_live()?;
        let cancel = Arc::clone(&self.cancel);
        {
            let live = self.live.as_mut().expect("ensure_live made one");
            cancel.begin(live);
        }
        let outcome = run(self);
        let cancelled = cancel.finish();
        match outcome {
            Ok(value) => Ok(value),
            Err(error) => {
                self.retire();
                if cancelled {
                    Err(Error::Cancelled)
                } else {
                    Err(crate::trap(error))
                }
            }
        }
    }

    fn guest<T>(
        &mut self,
        run: impl FnOnce(&mut Inner) -> wasmtime::Result<Result<T, CallError>>,
    ) -> Result<T, Error> {
        match self.call(run)? {
            Ok(value) => Ok(value),
            Err(CallError::Guest(error)) => Err(Error::Guest(error)),
            Err(CallError::Host(error)) => Err(error),
        }
    }

    fn validate(&self, lease: ShapeLease) -> Result<(), Error> {
        if lease.token != self.token {
            return Err(Error::WrongHost);
        }
        if lease.generation != self.generation {
            return Err(Error::StaleShape);
        }
        let live = self.live.as_ref().ok_or(Error::Closed)?;
        if live.shapes.contains_key(&lease.id) {
            Ok(())
        } else {
            Err(Error::StaleShape)
        }
    }

    /// Drain leases queued by dropped `Shape` values. A lease from another host
    /// or an earlier generation is skipped: its resource is already gone with
    /// the retired store, and its id may now name a new resource.
    fn drain_drops(&mut self) {
        let pending = self.drops.drain();
        if pending.is_empty() {
            return;
        }
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let token = self.token;
        for lease in pending {
            if lease.token != token || lease.generation != live.generation {
                continue;
            }
            if let Some(resource) = live.shapes.remove(&lease.id) {
                let _ = resource.resource_drop(&mut live.store);
            }
        }
    }
}

/// Check token and generation, then look the resource up.
fn lookup(
    live: &Live,
    token: u64,
    generation: u64,
    lease: ShapeLease,
) -> Result<ResourceAny, Error> {
    if lease.token != token {
        return Err(Error::WrongHost);
    }
    if lease.generation != generation {
        return Err(Error::StaleShape);
    }
    live.shapes.get(&lease.id).copied().ok_or(Error::StaleShape)
}

/// Store a guest resource under a fresh host id and wrap it as a `Shape`.
fn keep_shape(
    live: &mut Live,
    token: u64,
    resource: ResourceAny,
    origin: Option<Origin>,
    drops: Arc<DropQueue>,
) -> Shape {
    let id = live.next;
    live.next = live.next.wrapping_add(1);
    live.shapes.insert(id, resource);
    let lease = ShapeLease {
        token,
        generation: live.generation,
        id,
    };
    Shape::new(HostShape::owned(lease, origin, drops))
}

/// The owned lease behind a `Shape`, if it has one.
fn owned(shape: &Shape) -> Result<ShapeLease, Error> {
    match shape.downcast_ref::<HostShape>() {
        Some(HostShape {
            kind: ShapeKind::Owned { handle, .. },
        }) => Ok(handle.lease),
        Some(_) => Err(Error::SubShape),
        None => Err(Error::ForeignShape),
    }
}

/// The element origin of a `Shape`, for `is_degenerate`.
fn origin(shape: &Shape) -> Option<Origin> {
    match &shape.downcast_ref::<HostShape>()?.kind {
        ShapeKind::Owned { origin, .. } => origin.clone(),
        ShapeKind::Sub { parent, name } => Some(Origin {
            parent: *parent,
            name: name.clone(),
        }),
    }
}

fn to_wit_vec3(value: Vector3) -> WitVec3 {
    WitVec3 {
        x: value.x,
        y: value.y,
        z: value.z,
    }
}

fn from_wit_vec3(value: WitVec3) -> Vector3 {
    Vector3::new(value.x, value.y, value.z)
}

fn to_wit_placement(placement: &Placement) -> WitPlacement {
    WitPlacement {
        base: to_wit_vec3(placement.base),
        rotation: WitRotation {
            q: placement.rotation.q.to_vec(),
            raw_axis: placement.rotation.raw_axis.map(to_wit_vec3),
        },
    }
}

fn to_wit_element_kind(kind: ElementKind) -> WitElementKind {
    match kind {
        ElementKind::Solid => WitElementKind::Solid,
        ElementKind::Shell => WitElementKind::Shell,
        ElementKind::Face => WitElementKind::Face,
        ElementKind::Wire => WitElementKind::Wire,
        ElementKind::Edge => WitElementKind::Edge,
        ElementKind::Vertex => WitElementKind::Vertex,
    }
}

fn from_wit_element_kind(kind: WitElementKind) -> ElementKind {
    match kind {
        WitElementKind::Solid => ElementKind::Solid,
        WitElementKind::Shell => ElementKind::Shell,
        WitElementKind::Face => ElementKind::Face,
        WitElementKind::Wire => ElementKind::Wire,
        WitElementKind::Edge => ElementKind::Edge,
        WitElementKind::Vertex => ElementKind::Vertex,
    }
}

/// The capabilities the WIT surface actually wires.
///
/// `BOOLEANS` now covers both `fuse` and `cut`; `CHAMFER` stays excluded because
/// no WIT op exposes it. A caller therefore never sees a capability whose
/// operation would answer `UnsupportedOperation`.
const WIRED_CAPABILITIES: Capabilities = Capabilities::BOOLEANS
    .union(Capabilities::FILLET)
    .union(Capabilities::TESSELLATION)
    .union(Capabilities::TOPOLOGY);

fn mask_capabilities(reported: &CapabilitySet) -> Capabilities {
    let mut guest = Capabilities::empty();
    for op in &reported.supported_ops {
        guest = guest.union(match op.as_str() {
            "booleans" => Capabilities::BOOLEANS,
            "fillet" => Capabilities::FILLET,
            "chamfer" => Capabilities::CHAMFER,
            "tessellation" => Capabilities::TESSELLATION,
            "topology" => Capabilities::TOPOLOGY,
            _ => Capabilities::empty(),
        });
    }

    let mut wired = Capabilities::empty();
    for bit in [
        Capabilities::BOOLEANS,
        Capabilities::FILLET,
        Capabilities::CHAMFER,
        Capabilities::TESSELLATION,
        Capabilities::TOPOLOGY,
    ] {
        if guest.contains(bit) && WIRED_CAPABILITIES.contains(bit) {
            wired = wired.union(bit);
        }
    }
    wired
}

impl GeometryBackend for WasmGeometryHost {
    fn make_box(
        &self,
        length: f64,
        width: f64,
        height: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live.world.ferrocad_geometry_backend().call_make_box(
                &mut live.store,
                length,
                width,
                height,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn fuse(
        &self,
        a: &Shape,
        b: &Shape,
        tolerance: f64,
    ) -> Result<OpResult, ferrocad_geom::GeomError> {
        let a = owned(a)?;
        let b = owned(b)?;
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let a = lookup_or_return!(live, token, generation, a);
            let b = lookup_or_return!(live, token, generation, b);
            let result = live.world.ferrocad_geometry_backend().shape().call_fuse(
                &mut live.store,
                a,
                b,
                tolerance,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?;
        Ok(OpResult::new(shape, History::default()))
    }

    fn cut(
        &self,
        a: &Shape,
        b: &Shape,
        tolerance: f64,
    ) -> Result<OpResult, ferrocad_geom::GeomError> {
        let a = owned(a)?;
        let b = owned(b)?;
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let a = lookup_or_return!(live, token, generation, a);
            let b = lookup_or_return!(live, token, generation, b);
            let result = live.world.ferrocad_geometry_backend().shape().call_cut(
                &mut live.store,
                a,
                b,
                tolerance,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?;
        Ok(OpResult::new(shape, History::default()))
    }

    fn fillet(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        let names: Vec<String> = edges.iter().map(|edge| edge.name.clone()).collect();
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live.world.ferrocad_geometry_backend().shape().call_fillet(
                &mut live.store,
                resource,
                &names,
                radius,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?;
        Ok(OpResult::new(shape, History::default()))
    }

    fn place(
        &self,
        shape: &Shape,
        placement: &Placement,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        let placement = to_wit_placement(placement);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live.world.ferrocad_geometry_backend().shape().call_place(
                &mut live.store,
                resource,
                &placement,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn moved(
        &self,
        shape: &Shape,
        placement: &Placement,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        let placement = to_wit_placement(placement);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live.world.ferrocad_geometry_backend().shape().call_moved(
                &mut live.store,
                resource,
                &placement,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn transform_geometry(
        &self,
        shape: &Shape,
        matrix: &Matrix4,
        _copy: bool,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        let matrix = WitMat4x4 {
            m: matrix.m.to_vec(),
        };
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_transform_geometry(&mut live.store, resource, &matrix)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn bounds(&self, shape: &Shape) -> Option<(Vector3, Vector3)> {
        let lease = owned(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_bounds(&mut live.store, resource)?;
            Ok(result.map_err(CallError::Guest).map(|bounds| {
                bounds.map(|WitBounds { min, max }| (from_wit_vec3(min), from_wit_vec3(max)))
            }))
        })
        .ok()
        .flatten()
    }

    fn mass_properties(&self, shape: &Shape) -> Option<MassProperties> {
        let lease = owned(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_mass_properties(&mut live.store, resource)?;
            Ok(result.map_err(CallError::Guest).map(|mass| {
                mass.map(
                    |WitMassProperties {
                         volume,
                         area,
                         length,
                         center,
                     }| MassProperties {
                        length,
                        area,
                        volume,
                        center_of_mass: from_wit_vec3(center),
                    },
                )
            }))
        })
        .ok()
        .flatten()
    }

    fn shape_tolerance(&self, shape: &Shape) -> Result<f64, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_shape_tolerance(&mut live.store, resource)?;
            Ok(result.map_err(CallError::Guest))
        })?)
    }

    fn shape_hash(&self, shape: &Shape) -> Result<u64, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_shape_hash(&mut live.store, resource)?;
            Ok(result.map_err(CallError::Guest))
        })?)
    }

    fn is_valid(&self, shape: &Shape) -> bool {
        let Ok(lease) = owned(shape) else {
            return false;
        };
        let result: Result<Option<bool>, Error> = self.call(move |inner| {
            let live = inner.live.as_mut().expect("ensure_live made one");
            let token = inner.token;
            let generation = inner.generation;
            let resource = match lookup(live, token, generation, lease) {
                Ok(resource) => resource,
                Err(_) => return Ok(None),
            };
            Ok(Some(
                live.world
                    .ferrocad_geometry_backend()
                    .shape()
                    .call_is_valid(&mut live.store, resource)?,
            ))
        });
        matches!(result, Ok(Some(true)))
    }

    fn element_kind(&self, shape: &Shape) -> Option<ElementKind> {
        let lease = owned(shape).ok()?;
        let result: Result<Option<WitElementKind>, Error> = self.call(move |inner| {
            let live = inner.live.as_mut().expect("ensure_live made one");
            let token = inner.token;
            let generation = inner.generation;
            let resource = match lookup(live, token, generation, lease) {
                Ok(resource) => resource,
                Err(_) => return Ok(None),
            };
            Ok(live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_element_kind(&mut live.store, resource)?)
        });
        result.ok().flatten().map(from_wit_element_kind)
    }

    fn count_sub_shapes(
        &self,
        shape: &Shape,
        kind: &str,
    ) -> Result<usize, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        let kind = kind.to_string();
        let count = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_count_sub_shapes(&mut live.store, resource, &kind)?;
            Ok(result.map_err(CallError::Guest))
        })?;
        Ok(count as usize)
    }

    fn tessellate(
        &self,
        shape: &Shape,
        options: &TessellationOptions,
    ) -> Result<Tessellation, ferrocad_geom::GeomError> {
        let lease = owned(shape)?;
        let options = WitTessellationOptions {
            linear: options.linear_deflection,
            angular: options.angular_deflection,
            relative: options.relative,
        };
        let bytes = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_tessellate_binary(&mut live.store, resource, options)?;
            Ok(result.map_err(CallError::Guest))
        })?;
        Ok(ferrocad_geom::decode_tessellation(&bytes)?)
    }

    fn elements(&self, shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(lease) = owned(shape) else {
            return Vec::new();
        };
        let kind = to_wit_element_kind(kind);
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_elements(&mut live.store, resource, kind)?;
            Ok(result.map_err(CallError::Guest).map(|names| {
                names
                    .into_iter()
                    .map(|name| ElementRef {
                        shape: Shape::new(HostShape::sub(lease, &name)),
                        name,
                    })
                    .collect()
            }))
        })
        .unwrap_or_default()
    }

    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape> {
        let lease = owned(shape).ok()?;
        let name = name.to_string();
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_resolve(&mut live.store, resource, &name)?;
            Ok(result.map_err(CallError::Guest).map(|resolved| {
                resolved.map(|resource| {
                    let origin = Origin {
                        parent: lease,
                        name: name.clone(),
                    };
                    keep_shape(live, token, resource, Some(origin), drops)
                })
            }))
        })
        .ok()
        .flatten()
    }

    fn save_shape(&self, shape: &Shape) -> Vec<u8> {
        let Ok(lease) = owned(shape) else {
            return Vec::new();
        };
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let resource = lookup_or_return!(live, token, generation, lease);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_save_shape(&mut live.store, resource)?;
            Ok(result.map_err(CallError::Guest))
        })
        .unwrap_or_default()
    }

    fn load_shape(&self, bytes: &[u8]) -> Option<Shape> {
        let bytes = bytes.to_vec();
        self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_load_shape(&mut live.store, &bytes)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })
        .ok()
    }

    fn is_degenerate(&self, edge: &Shape) -> Result<bool, ferrocad_geom::GeomError> {
        let Some(origin) = origin(edge) else {
            return Err(unsupported("is_degenerate"));
        };
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let parent = lookup_or_return!(live, token, generation, origin.parent);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_is_edge_degenerate(&mut live.store, parent, &origin.name)?;
            Ok(result.map_err(CallError::Guest))
        })?)
    }

    fn capabilities(&self) -> Capabilities {
        match self.call(move |inner| {
            let live = inner.live.as_mut().expect("ensure_live made one");
            live.world
                .ferrocad_geometry_backend()
                .call_capabilities(&mut live.store)
        }) {
            Ok(reported) => mask_capabilities(&reported),
            Err(_) => Capabilities::empty(),
        }
    }
}
