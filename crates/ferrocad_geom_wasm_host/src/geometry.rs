// wasm-audit: native-only — this host runs a Wasmtime worker on a std thread;
// the browser uses the main-thread jco bridge instead.

//! `GeometryBackend` over a `ferrocad:geometry@0.1.0` component.
//!
//! This is the generic host: it names no kernel and depends on no OCCT crate.
//! The generated `host-shape` block wires the mechanical WIT surface (transforms,
//! shape/list/vector/parameter queries and two-shape predicates); the
//! hand-written methods wire `make_box`, `save_shape`, `load_shape`, `fillet`,
//! `fuse`, `cut`, `place`, `moved`, `transform_geometry`, `bounds`,
//! `mass_properties`, `shape_tolerance`, `shape_hash`, `is_valid`,
//! `element_kind`, `count_sub_shapes`, `is_edge_degenerate`, `tessellate_binary`,
//! `elements`, `resolve` and `capabilities`. Every other trait method keeps its
//! `UnsupportedOperation` default.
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
    Capabilities, Continuity, ElementKind, ElementRef, FailureKind, GeomError, GeometryBackend,
    History, MassProperties, OpResult, PrincipalProperties, Shape, ShapeDistance, Tessellation,
    TessellationOptions, ToleranceKind, UnsupportedOperation, unsupported,
};
use ferrocad_types::{Matrix4, Placement, Vector3};

use crate::{Error, engine, load};

wasmtime::component::bindgen!({
    path: "../ferrocad_geom_wit/wit",
    world: "geometry-kernel",
});

pub use self::exports::ferrocad::geometry::types::{
    Arc as WitArc, ArcOfHyperbola as WitArcOfHyperbola, ArcOfParabola as WitArcOfParabola,
    BezierCurve as WitBezierCurve, Bounds as WitBounds, BsplineCurve as WitBsplineCurve,
    CapabilitySet, Circle as WitCircle, Continuity as WitContinuity, EdgeCurve as WitEdgeCurve,
    ElementKind as WitElementKind, Ellipse as WitEllipse, EllipticalArc as WitEllipticalArc,
    Error as GuestError, Hyperbola as WitHyperbola, InvalidError, InvalidReason, Line as WitLine,
    LineSegment as WitLineSegment, MassProperties as WitMassProperties, Mat4x4 as WitMat4x4,
    Orientation, Parabola as WitParabola, Placement as WitPlacement,
    PrincipalProperties as WitPrincipalProperties, Rotation as WitRotation, ShapeType,
    TessellationOptions as WitTessellationOptions, ToleranceKind as WitToleranceKind,
    Vec3 as WitVec3,
};

// The DTO conversions below name the generated types through this alias so the
// surface/curve record families stay one import.
use self::exports::ferrocad::geometry::types as wit;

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
#[derive(Clone)]
struct Origin {
    parent_handle: Arc<LeaseHandle>,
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
    /// A named element of `parent_handle`; it owns no guest resource of its
    /// own, but keeps the parent's lease alive so the view outlives the
    /// `Shape` the caller enumerated it from.
    Sub {
        parent_handle: Arc<LeaseHandle>,
        name: String,
    },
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

    fn sub(parent_handle: &Arc<LeaseHandle>, name: impl Into<String>) -> Self {
        Self {
            kind: ShapeKind::Sub {
                parent_handle: Arc::clone(parent_handle),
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

/// The `LeaseHandle` that keeps a shape's resource (or its parent's) alive.
fn shape_handle(shape: &Shape) -> Result<Arc<LeaseHandle>, Error> {
    match shape.downcast_ref::<HostShape>() {
        Some(HostShape {
            kind: ShapeKind::Owned { handle, .. },
        }) => Ok(Arc::clone(handle)),
        Some(HostShape {
            kind: ShapeKind::Sub { parent_handle, .. },
        }) => Ok(Arc::clone(parent_handle)),
        None => Err(Error::ForeignShape),
    }
}

/// The element origin of a `Shape`, for `is_degenerate`.
fn origin(shape: &Shape) -> Option<Origin> {
    match &shape.downcast_ref::<HostShape>()?.kind {
        ShapeKind::Owned { origin, .. } => origin.clone(),
        ShapeKind::Sub {
            parent_handle,
            name,
        } => Some(Origin {
            parent_handle: Arc::clone(parent_handle),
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

fn to_wit_tolerance_kind(kind: ToleranceKind) -> WitToleranceKind {
    match kind {
        ToleranceKind::All => WitToleranceKind::All,
        ToleranceKind::Vertex => WitToleranceKind::Vertex,
        ToleranceKind::Edge => WitToleranceKind::Edge,
        ToleranceKind::Face => WitToleranceKind::Face,
        ToleranceKind::Wire => WitToleranceKind::Wire,
        ToleranceKind::Shell => WitToleranceKind::Shell,
        ToleranceKind::Solid => WitToleranceKind::Solid,
    }
}

fn from_wit_continuity(value: WitContinuity) -> Continuity {
    match value {
        WitContinuity::C0 => Continuity::C0,
        WitContinuity::G1 => Continuity::G1,
        WitContinuity::C1 => Continuity::C1,
        WitContinuity::G2 => Continuity::G2,
        WitContinuity::C2 => Continuity::C2,
    }
}

fn vec3_to_array(value: WitVec3) -> [f64; 3] {
    [value.x, value.y, value.z]
}

fn mat4_from_wit(matrix: WitMat4x4) -> Option<Matrix4> {
    matrix.m.try_into().ok().map(|m| Matrix4 { m })
}

fn principal_from_wit(properties: WitPrincipalProperties) -> Option<PrincipalProperties> {
    let moments: [f64; 3] = properties.moments.try_into().ok()?;
    let axes: [Vector3; 3] = properties
        .axes
        .into_iter()
        .map(from_wit_vec3)
        .collect::<Vec<_>>()
        .try_into()
        .ok()?;
    let radius_of_gyration: [f64; 3] = properties.radius_of_gyration.try_into().ok()?;
    Some(PrincipalProperties {
        symmetry_axis: properties.symmetry_axis,
        symmetry_point: properties.symmetry_point,
        moments: (moments[0], moments[1], moments[2]),
        axes: (axes[0], axes[1], axes[2]),
        radius_of_gyration: (
            radius_of_gyration[0],
            radius_of_gyration[1],
            radius_of_gyration[2],
        ),
    })
}

/// A shape handle as the generated query methods see it: an owned resource, or a
/// named sub-shape view that must be resolved inside the worker job.
enum ShapeAccess {
    Owned(Arc<LeaseHandle>),
    Sub {
        parent: Arc<LeaseHandle>,
        name: String,
    },
}

fn shape_access(shape: &Shape) -> Result<ShapeAccess, Error> {
    match shape.downcast_ref::<HostShape>() {
        Some(HostShape {
            kind: ShapeKind::Owned { handle, .. },
        }) => Ok(ShapeAccess::Owned(Arc::clone(handle))),
        Some(HostShape {
            kind:
                ShapeKind::Sub {
                    parent_handle,
                    name,
                },
        }) => Ok(ShapeAccess::Sub {
            parent: Arc::clone(parent_handle),
            name: name.clone(),
        }),
        None => Err(Error::ForeignShape),
    }
}

/// Resolve `access` to an owned guest resource inside the current worker job.
///
/// A sub-shape view is resolved here (one hop, no extra channel round trip) and
/// the caller must drop the returned temporary after the query — the `bool` is
/// `true` for that case. The temporary is never registered in the lease map, so
/// a query loop over sub-shapes cannot leak it past the call.
fn resolve_in_job(
    live: &mut Live,
    token: u64,
    generation: u64,
    access: ShapeAccess,
) -> wasmtime::Result<Result<(ResourceAny, bool), CallError>> {
    match access {
        ShapeAccess::Owned(handle) => match lookup(live, token, generation, handle.lease) {
            Ok(resource) => Ok(Ok((resource, false))),
            Err(error) => Ok(Err(CallError::Host(error))),
        },
        ShapeAccess::Sub { parent, name } => {
            let parent_resource = match lookup(live, token, generation, parent.lease) {
                Ok(resource) => resource,
                Err(error) => return Ok(Err(CallError::Host(error))),
            };
            let resolved = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_resolve(&mut live.store, parent_resource, &name)?;
            match resolved {
                Ok(Some(resource)) => Ok(Ok((resource, true))),
                Ok(None) => Ok(Err(CallError::Guest(GuestError::Invalid(InvalidError {
                    reason: InvalidReason::UnresolvableElement,
                    message: format!("no element named {name}"),
                })))),
                Err(error) => Ok(Err(CallError::Guest(error))),
            }
        }
    }
}

/// Resolve several shapes to guest resources inside the current job.
///
/// `elements` hands out sub-shape views, and callers pass those straight back to
/// an operation (`Part.Wire(shape.Edges)`, `makeShell`, …), so an input must be
/// resolved here rather than rejected by [`owned`]. The second vector holds the
/// temporary resources a sub-shape view produced; the caller drops them after
/// the call.
fn resolve_all(
    live: &mut Live,
    token: u64,
    generation: u64,
    accesses: Vec<ShapeAccess>,
) -> wasmtime::Result<Result<(Vec<ResourceAny>, Vec<ResourceAny>), CallError>> {
    let mut resources = Vec::with_capacity(accesses.len());
    let mut temporaries = Vec::new();
    for access in accesses {
        match resolve_in_job(live, token, generation, access)? {
            Ok((resource, temporary)) => {
                resources.push(resource);
                if temporary {
                    temporaries.push(resource);
                }
            }
            Err(error) => return Ok(Err(error)),
        }
    }
    Ok(Ok((resources, temporaries)))
}

/// Drop the temporary resources [`resolve_all`] produced for sub-shape views.
fn drop_temporaries(live: &mut Live, temporaries: Vec<ResourceAny>) {
    for resource in temporaries {
        let _ = resource.resource_drop(&mut live.store);
    }
}

/// The capabilities the WIT surface actually wires.
///
/// `BOOLEANS` covers `fuse`, `cut` and `common`; `CHAMFER` is wired by the
/// `chamfer` op. A caller therefore never sees a capability whose operation
/// would answer `UnsupportedOperation`.
const WIRED_CAPABILITIES: Capabilities = Capabilities::BOOLEANS
    .union(Capabilities::FILLET)
    .union(Capabilities::CHAMFER)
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

fn curve_error(error: ferrocad_curves::CurveError) -> ferrocad_geom::GeomError {
    format!("invalid curve: {error:?}").into()
}

fn wit_circle(circle: &ferrocad_curves::Circle) -> WitCircle {
    WitCircle {
        center: to_wit_vec3(circle.center()),
        normal: to_wit_vec3(circle.normal()),
        x_axis: to_wit_vec3(circle.x_axis()),
        radius: circle.radius(),
    }
}

fn wit_ellipse(ellipse: &ferrocad_curves::Ellipse) -> WitEllipse {
    WitEllipse {
        center: to_wit_vec3(ellipse.center()),
        normal: to_wit_vec3(ellipse.normal()),
        x_axis: to_wit_vec3(ellipse.x_axis()),
        major_radius: ellipse.major_radius(),
        minor_radius: ellipse.minor_radius(),
    }
}

fn wit_hyperbola(hyperbola: &ferrocad_curves::Hyperbola) -> WitHyperbola {
    WitHyperbola {
        center: to_wit_vec3(hyperbola.center()),
        normal: to_wit_vec3(hyperbola.normal()),
        x_axis: to_wit_vec3(hyperbola.x_axis()),
        major_radius: hyperbola.major_radius(),
        minor_radius: hyperbola.minor_radius(),
    }
}

fn wit_parabola(parabola: &ferrocad_curves::Parabola) -> WitParabola {
    WitParabola {
        vertex: to_wit_vec3(parabola.vertex()),
        normal: to_wit_vec3(parabola.normal()),
        x_axis: to_wit_vec3(parabola.x_axis()),
        focal: parabola.focal(),
    }
}

fn circle_from_wit(
    circle: &WitCircle,
) -> Result<ferrocad_curves::Circle, ferrocad_geom::GeomError> {
    ferrocad_curves::Circle::with_axis(
        from_wit_vec3(circle.center),
        from_wit_vec3(circle.normal),
        from_wit_vec3(circle.x_axis),
        circle.radius,
    )
    .map_err(curve_error)
}

fn ellipse_from_wit(
    ellipse: &WitEllipse,
) -> Result<ferrocad_curves::Ellipse, ferrocad_geom::GeomError> {
    ferrocad_curves::Ellipse::with_axis(
        from_wit_vec3(ellipse.center),
        from_wit_vec3(ellipse.normal),
        from_wit_vec3(ellipse.x_axis),
        ellipse.major_radius,
        ellipse.minor_radius,
    )
    .map_err(curve_error)
}

fn hyperbola_from_wit(
    hyperbola: &WitHyperbola,
) -> Result<ferrocad_curves::Hyperbola, ferrocad_geom::GeomError> {
    ferrocad_curves::Hyperbola::with_axis(
        from_wit_vec3(hyperbola.center),
        from_wit_vec3(hyperbola.normal),
        from_wit_vec3(hyperbola.x_axis),
        hyperbola.major_radius,
        hyperbola.minor_radius,
    )
    .map_err(curve_error)
}

fn parabola_from_wit(
    parabola: &WitParabola,
) -> Result<ferrocad_curves::Parabola, ferrocad_geom::GeomError> {
    ferrocad_curves::Parabola::with_axis(
        from_wit_vec3(parabola.vertex),
        from_wit_vec3(parabola.normal),
        from_wit_vec3(parabola.x_axis),
        parabola.focal,
    )
    .map_err(curve_error)
}

fn edge_curve_to_wit(
    curve: &ferrocad_curves::EdgeCurve,
) -> Result<WitEdgeCurve, ferrocad_geom::GeomError> {
    use ferrocad_curves::EdgeCurve as R;
    Ok(match curve {
        R::Line(line) => WitEdgeCurve::Line(WitLine {
            origin: to_wit_vec3(line.origin()),
            direction: to_wit_vec3(line.direction()),
        }),
        R::LineSegment(segment) => WitEdgeCurve::LineSegment(WitLineSegment {
            start: to_wit_vec3(segment.start()),
            end: to_wit_vec3(segment.end()),
        }),
        R::Circle(circle) => WitEdgeCurve::Circle(wit_circle(circle)),
        R::Arc(arc) => WitEdgeCurve::Arc(WitArc {
            circle: wit_circle(&arc.circle()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::Ellipse(ellipse) => WitEdgeCurve::Ellipse(wit_ellipse(ellipse)),
        R::EllipticalArc(arc) => WitEdgeCurve::EllipticalArc(WitEllipticalArc {
            ellipse: wit_ellipse(&arc.ellipse()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::Hyperbola(hyperbola) => WitEdgeCurve::Hyperbola(wit_hyperbola(hyperbola)),
        R::ArcOfHyperbola(arc) => WitEdgeCurve::ArcOfHyperbola(WitArcOfHyperbola {
            hyperbola: wit_hyperbola(&arc.hyperbola()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::Parabola(parabola) => WitEdgeCurve::Parabola(wit_parabola(parabola)),
        R::ArcOfParabola(arc) => WitEdgeCurve::ArcOfParabola(WitArcOfParabola {
            parabola: wit_parabola(&arc.parabola()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::BezierCurve(bezier) => WitEdgeCurve::Bezier(WitBezierCurve {
            poles: bezier
                .poles()
                .iter()
                .map(|pole| to_wit_vec3(*pole))
                .collect(),
            weights: bezier.weights().to_vec(),
            first: bezier.first(),
            last: bezier.last(),
        }),
        R::BSplineCurve(nurbs) => WitEdgeCurve::Bspline(WitBsplineCurve {
            degree: nurbs.degree(),
            knots: nurbs.knots().to_vec(),
            mults: nurbs.mults().to_vec(),
            poles: nurbs
                .poles()
                .iter()
                .map(|pole| to_wit_vec3(*pole))
                .collect(),
            weights: nurbs.weights().to_vec(),
            periodic: nurbs.is_periodic(),
        }),
        R::OffsetCurve(_) => return Err(unsupported("offset curve")),
    })
}

fn edge_curve_from_wit(
    curve: WitEdgeCurve,
) -> Result<ferrocad_curves::EdgeCurve, ferrocad_geom::GeomError> {
    use ferrocad_curves::{
        Arc, ArcOfHyperbola, ArcOfParabola, BezierCurve, EdgeCurve, EllipticalArc, Line,
        LineSegment, NurbsCurve,
    };
    Ok(match curve {
        WitEdgeCurve::Line(line) => EdgeCurve::Line(
            Line::new(from_wit_vec3(line.origin), from_wit_vec3(line.direction))
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::LineSegment(segment) => EdgeCurve::LineSegment(
            LineSegment::new(from_wit_vec3(segment.start), from_wit_vec3(segment.end))
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Circle(circle) => EdgeCurve::Circle(circle_from_wit(&circle)?),
        WitEdgeCurve::Arc(arc) => EdgeCurve::Arc(
            Arc::new(circle_from_wit(&arc.circle)?, arc.first, arc.last).map_err(curve_error)?,
        ),
        WitEdgeCurve::Ellipse(ellipse) => EdgeCurve::Ellipse(ellipse_from_wit(&ellipse)?),
        WitEdgeCurve::EllipticalArc(arc) => EdgeCurve::EllipticalArc(
            EllipticalArc::new(ellipse_from_wit(&arc.ellipse)?, arc.first, arc.last)
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Hyperbola(hyperbola) => EdgeCurve::Hyperbola(hyperbola_from_wit(&hyperbola)?),
        WitEdgeCurve::ArcOfHyperbola(arc) => EdgeCurve::ArcOfHyperbola(
            ArcOfHyperbola::new(hyperbola_from_wit(&arc.hyperbola)?, arc.first, arc.last)
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Parabola(parabola) => EdgeCurve::Parabola(parabola_from_wit(&parabola)?),
        WitEdgeCurve::ArcOfParabola(arc) => EdgeCurve::ArcOfParabola(
            ArcOfParabola::new(parabola_from_wit(&arc.parabola)?, arc.first, arc.last)
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Bezier(curve) => EdgeCurve::BezierCurve(
            BezierCurve::with_range(
                curve.poles.into_iter().map(from_wit_vec3).collect(),
                curve.weights,
                curve.first,
                curve.last,
            )
            .map_err(curve_error)?,
        ),
        WitEdgeCurve::Bspline(curve) => {
            let poles = curve.poles.into_iter().map(from_wit_vec3).collect();
            let nurbs = if curve.periodic {
                NurbsCurve::new_periodic(
                    curve.degree,
                    curve.knots,
                    curve.mults,
                    poles,
                    curve.weights,
                )
            } else {
                NurbsCurve::new(curve.degree, curve.knots, curve.mults, poles, curve.weights)
            }
            .map_err(curve_error)?;
            EdgeCurve::BSplineCurve(nurbs)
        }
    })
}

fn surface_data_from_wit(data: wit::SurfaceData) -> ferrocad_geom::SurfaceData {
    use ferrocad_geom::SurfaceData as R;
    match data {
        wit::SurfaceData::Plane(plane) => R::Plane {
            origin: from_wit_vec3(plane.origin),
            x_dir: from_wit_vec3(plane.x_dir),
            y_dir: from_wit_vec3(plane.y_dir),
            normal: from_wit_vec3(plane.normal),
        },
        wit::SurfaceData::Cylinder(c) => R::Cylinder {
            origin: from_wit_vec3(c.origin),
            axis: from_wit_vec3(c.axis),
            x_dir: from_wit_vec3(c.x_dir),
            radius: c.radius,
            direct: c.direct,
        },
        wit::SurfaceData::Sphere(s) => R::Sphere {
            center: from_wit_vec3(s.center),
            axis: from_wit_vec3(s.axis),
            x_dir: from_wit_vec3(s.x_dir),
            radius: s.radius,
            direct: s.direct,
        },
        wit::SurfaceData::Cone(c) => R::Cone {
            origin: from_wit_vec3(c.origin),
            axis: from_wit_vec3(c.axis),
            x_dir: from_wit_vec3(c.x_dir),
            radius: c.radius,
            semi_angle: c.semi_angle,
            direct: c.direct,
        },
        wit::SurfaceData::Torus(t) => R::Torus {
            center: from_wit_vec3(t.center),
            axis: from_wit_vec3(t.axis),
            x_dir: from_wit_vec3(t.x_dir),
            major_radius: t.major_radius,
            minor_radius: t.minor_radius,
            direct: t.direct,
        },
        wit::SurfaceData::Other(other) => R::Other {
            type_id: other.type_id,
        },
    }
}

fn surface_spec_to_wit(spec: &ferrocad_geom::SurfaceSpec) -> wit::SurfaceSpec {
    use ferrocad_geom::SurfaceSpec as R;
    match spec {
        R::Plane {
            origin,
            normal,
            x_dir,
            direct,
        } => wit::SurfaceSpec::Plane(wit::PlaneSpec {
            origin: to_wit_vec3(*origin),
            normal: to_wit_vec3(*normal),
            x_dir: to_wit_vec3(*x_dir),
            direct: *direct,
        }),
        R::Cylinder {
            origin,
            axis,
            x_dir,
            radius,
            direct,
        } => wit::SurfaceSpec::Cylinder(wit::CylinderSpec {
            origin: to_wit_vec3(*origin),
            axis: to_wit_vec3(*axis),
            x_dir: to_wit_vec3(*x_dir),
            radius: *radius,
            direct: *direct,
        }),
        R::Cone {
            origin,
            axis,
            x_dir,
            radius,
            semi_angle,
            direct,
        } => wit::SurfaceSpec::Cone(wit::ConeSpec {
            origin: to_wit_vec3(*origin),
            axis: to_wit_vec3(*axis),
            x_dir: to_wit_vec3(*x_dir),
            radius: *radius,
            semi_angle: *semi_angle,
            direct: *direct,
        }),
        R::Sphere {
            center,
            axis,
            x_dir,
            radius,
            direct,
        } => wit::SurfaceSpec::Sphere(wit::SphereSpec {
            center: to_wit_vec3(*center),
            axis: to_wit_vec3(*axis),
            x_dir: to_wit_vec3(*x_dir),
            radius: *radius,
            direct: *direct,
        }),
        R::Torus {
            center,
            axis,
            x_dir,
            major_radius,
            minor_radius,
            direct,
        } => wit::SurfaceSpec::Torus(wit::TorusSpec {
            center: to_wit_vec3(*center),
            axis: to_wit_vec3(*axis),
            x_dir: to_wit_vec3(*x_dir),
            major_radius: *major_radius,
            minor_radius: *minor_radius,
            direct: *direct,
        }),
    }
}

fn pcurve_from_wit(data: wit::PcurveData) -> ferrocad_geom::Bspline2dData {
    ferrocad_geom::Bspline2dData {
        degree: data.degree,
        periodic: data.periodic,
        rational: data.rational,
        poles: data.poles.into_iter().map(|uv| (uv.u, uv.v)).collect(),
        weights: data.weights,
        knots: data.knots,
        multiplicities: data.multiplicities,
        first_parameter: data.first_parameter,
        last_parameter: data.last_parameter,
    }
}

fn bspline_surface_data_from_wit(
    data: wit::BsplineSurfaceData,
) -> ferrocad_geom::BsplineSurfaceData {
    ferrocad_geom::BsplineSurfaceData {
        u_knots: data.u_knots,
        v_knots: data.v_knots,
        u_bounds: (data.u_bounds.first, data.u_bounds.last),
        v_bounds: (data.v_bounds.first, data.v_bounds.last),
    }
}

fn nurbs_curve_to_wit(curve: &ferrocad_curves::NurbsCurve) -> wit::NurbsCurve {
    wit::NurbsCurve {
        degree: curve.degree(),
        knots: curve.knots().to_vec(),
        mults: curve.mults().to_vec(),
        poles: curve
            .poles()
            .iter()
            .map(|pole| to_wit_vec3(*pole))
            .collect(),
        weights: curve.weights().to_vec(),
        periodic: curve.is_periodic(),
    }
}

fn nurbs_curve_from_wit(
    curve: wit::NurbsCurve,
) -> Result<ferrocad_curves::NurbsCurve, ferrocad_geom::GeomError> {
    let poles = curve.poles.into_iter().map(from_wit_vec3).collect();
    if curve.periodic {
        ferrocad_curves::NurbsCurve::new_periodic(
            curve.degree,
            curve.knots,
            curve.mults,
            poles,
            curve.weights,
        )
        .map_err(curve_error)
    } else {
        ferrocad_curves::NurbsCurve::new(
            curve.degree,
            curve.knots,
            curve.mults,
            poles,
            curve.weights,
        )
        .map_err(curve_error)
    }
}

fn bspline_edit_to_wit(edit: &ferrocad_geom::BsplineEdit) -> wit::BsplineEdit {
    use ferrocad_geom::BsplineEdit as R;
    match edit {
        R::IncreaseDegree { degree } => {
            wit::BsplineEdit::IncreaseDegree(wit::BsplineEditIncreaseDegree { degree: *degree })
        }
        R::IncreaseMultiplicity {
            index,
            multiplicity,
        } => wit::BsplineEdit::IncreaseMultiplicity(wit::BsplineEditIncreaseMultiplicity {
            index: *index,
            multiplicity: *multiplicity,
        }),
        R::IncreaseMultiplicityRange {
            from_index,
            to_index,
            multiplicity,
        } => {
            wit::BsplineEdit::IncreaseMultiplicityRange(wit::BsplineEditIncreaseMultiplicityRange {
                from_index: *from_index,
                to_index: *to_index,
                multiplicity: *multiplicity,
            })
        }
        R::IncrementMultiplicity {
            from_index,
            to_index,
            increment,
        } => wit::BsplineEdit::IncrementMultiplicity(wit::BsplineEditIncrementMultiplicity {
            from_index: *from_index,
            to_index: *to_index,
            increment: *increment,
        }),
        R::InsertKnots {
            knots,
            multiplicities,
            tolerance,
            add,
        } => wit::BsplineEdit::InsertKnots(wit::BsplineEditInsertKnots {
            knots: knots.clone(),
            multiplicities: multiplicities.clone(),
            tolerance: *tolerance,
            add: *add,
        }),
        R::SetKnot {
            index,
            value,
            multiplicity,
        } => wit::BsplineEdit::SetKnot(wit::BsplineEditSetKnot {
            index: *index,
            value: *value,
            multiplicity: *multiplicity,
        }),
        R::Segment { u1, u2 } => {
            wit::BsplineEdit::Segment(wit::BsplineEditSegment { u1: *u1, u2: *u2 })
        }
        R::RemoveKnot {
            index,
            multiplicity,
            tolerance,
        } => wit::BsplineEdit::RemoveKnot(wit::BsplineEditRemoveKnot {
            index: *index,
            multiplicity: *multiplicity,
            tolerance: *tolerance,
        }),
        R::SetPeriodicity { periodic } => {
            wit::BsplineEdit::SetPeriodicity(wit::BsplineEditSetPeriodicity {
                periodic: *periodic,
            })
        }
    }
}

/// Map the WIT `invalid-reason` onto the kernel-neutral one.
fn reason_from_wit(reason: InvalidReason) -> ferrocad_geom::InvalidReason {
    use ferrocad_geom::InvalidReason as Domain;
    match reason {
        InvalidReason::NonPositiveValue => Domain::NonPositiveValue,
        InvalidReason::EmptySelection => Domain::EmptySelection,
        InvalidReason::NullShape => Domain::NullShape,
        InvalidReason::EdgeNotOnShape => Domain::EdgeNotOnShape,
        InvalidReason::UnresolvableElement => Domain::UnresolvableElement,
        InvalidReason::DegenerateProfile => Domain::DegenerateProfile,
        InvalidReason::FilletOnFilletEdge => Domain::FilletOnFilletEdge,
        InvalidReason::RadiusExceedsLocalCurvature => Domain::RadiusExceedsLocalCurvature,
        InvalidReason::Other => Domain::Other("other".to_string()),
    }
}

/// Intern the operation names a guest refusal can carry. `FailureKind::Kernel`
/// holds a `&'static str`, while the WIT error carries a `String`; only the
/// builders/dress-ups the conformance treats as refusals are listed, and
/// anything else keeps the doorway tag.
fn intern_operation(operation: &str) -> &'static str {
    match operation {
        "" => "",
        "fillet" => "fillet",
        "fillet_variable" => "fillet_variable",
        "chamfer" => "chamfer",
        "make_thickness" => "make_thickness",
        "make_offset" => "make_offset",
        "offset2d" => "offset2d",
        "offset_2d" => "offset_2d",
        "make_loft" => "make_loft",
        "make_thread" => "make_thread",
        "make_pipe" => "make_pipe",
        "make_bspline_edge" => "make_bspline_edge",
        "sew" => "sew",
        "shape ownership" => "shape ownership",
        _ => "wasm",
    }
}

impl GeometryBackend for WasmGeometryHost {
    fn classify(&self, error: &GeomError) -> FailureKind {
        if error.downcast_ref::<UnsupportedOperation>().is_some() {
            return FailureKind::Invalid {
                reason: ferrocad_geom::InvalidReason::Other(error.to_string()),
                message: error.to_string(),
            };
        }
        match error.downcast_ref::<Error>() {
            Some(Error::Guest(GuestError::Invalid(invalid))) => FailureKind::Invalid {
                reason: reason_from_wit(invalid.reason),
                message: invalid.message.clone(),
            },
            Some(Error::Guest(GuestError::NotDone(operation))) => FailureKind::Kernel {
                operation: intern_operation(operation),
                message: format!("OCCT operation `{operation}` did not complete"),
            },
            Some(Error::Guest(GuestError::Unsupported(name))) => FailureKind::Invalid {
                reason: ferrocad_geom::InvalidReason::Other(name.clone()),
                message: format!("unsupported: {name}"),
            },
            Some(Error::Guest(GuestError::Kernel(error))) => FailureKind::Kernel {
                operation: intern_operation(&error.operation),
                message: error.message.clone(),
            },
            // A stale/foreign handle is the caller's mistake, matching the raw
            // host's classification. A trap or lifecycle failure is the kernel.
            Some(Error::StaleShape) | Some(Error::WrongHost) | Some(Error::ForeignShape) => {
                FailureKind::Invalid {
                    reason: ferrocad_geom::InvalidReason::NullShape,
                    message: error.to_string(),
                }
            }
            _ => FailureKind::Kernel {
                operation: "wasm",
                message: error.to_string(),
            },
        }
    }
    fn make_edge(
        &self,
        curve: &ferrocad_curves::EdgeCurve,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let curve = edge_curve_to_wit(curve)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_edge(&mut live.store, &curve)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn curve_of(
        &self,
        shape: &Shape,
    ) -> Result<ferrocad_curves::EdgeCurve, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let wit = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_curve_of(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest))
        })?;
        edge_curve_from_wit(wit)
    }

    fn surface_type(&self, shape: &Shape) -> Option<String> {
        let access = shape_access(shape).ok()?;
        self.call(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(_) => return Ok(None),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_surface_type(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            result
        })
        .ok()?
    }

    fn surface_data(&self, shape: &Shape) -> Option<ferrocad_geom::SurfaceData> {
        let access = shape_access(shape).ok()?;
        let value: Option<wit::SurfaceData> = self
            .call(move |inner| {
                let token = inner.token;
                let generation = inner.generation;
                let live = inner.live.as_mut().expect("ensure_live made one");
                let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                    Ok(pair) => pair,
                    Err(_) => return Ok(None),
                };
                let result = live
                    .world
                    .ferrocad_geometry_backend()
                    .shape()
                    .call_surface_data(&mut live.store, resource);
                if temporary {
                    let _ = resource.resource_drop(&mut live.store);
                }
                result
            })
            .ok()?;
        value.map(surface_data_from_wit)
    }

    fn make_face_on_surface(
        &self,
        surface: &ferrocad_geom::SurfaceSpec,
        wires: &[Shape],
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let surface = surface_spec_to_wit(surface);
        let mut leases = Vec::with_capacity(wires.len());
        for wire in wires {
            leases.push(owned(wire)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let mut resources = Vec::with_capacity(leases.len());
            for lease in &leases {
                resources.push(lookup_or_return!(live, token, generation, *lease));
            }
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_face_on_surface(&mut live.store, surface, &resources)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_face_on_band(
        &self,
        surface: &ferrocad_geom::SurfaceSpec,
        u1: f64,
        u2: f64,
        v1: f64,
        v2: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let surface = surface_spec_to_wit(surface);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_face_on_band(&mut live.store, surface, u1, u2, v1, v2)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn face_curve_on_surface(
        &self,
        face: &Shape,
        edge: &Shape,
    ) -> Result<Option<ferrocad_geom::Bspline2dData>, ferrocad_geom::GeomError> {
        let face_access = shape_access(face)?;
        let edge_access = shape_access(edge)?;
        let wit = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (face, face_temporary) = match resolve_in_job(live, token, generation, face_access)?
            {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (edge, edge_temporary) = match resolve_in_job(live, token, generation, edge_access)?
            {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_curve_on_surface(&mut live.store, face, edge);
            if face_temporary {
                let _ = face.resource_drop(&mut live.store);
            }
            if edge_temporary {
                let _ = edge.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest))
        })?;
        Ok(wit.map(pcurve_from_wit))
    }

    fn bspline_surface_interpolate(
        &self,
        rows: &[Vec<Vector3>],
    ) -> Result<ferrocad_geom::BsplineSurfaceData, ferrocad_geom::GeomError> {
        let rows: Vec<Vec<WitVec3>> = rows
            .iter()
            .map(|row| row.iter().map(|point| to_wit_vec3(*point)).collect())
            .collect();
        Ok(self.guest(move |inner| {
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_bspline_surface_interpolate(&mut live.store, &rows)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(bspline_surface_data_from_wit))
        })?)
    }

    fn bspline_edit(
        &self,
        curve: &ferrocad_curves::NurbsCurve,
        edit: &ferrocad_geom::BsplineEdit,
    ) -> Result<ferrocad_curves::NurbsCurve, ferrocad_geom::GeomError> {
        let curve = nurbs_curve_to_wit(curve);
        let edit = bspline_edit_to_wit(edit);
        let wit = self.guest(move |inner| {
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_bspline_edit_curve(&mut live.store, &curve, &edit)?;
            Ok(result.map_err(CallError::Guest))
        })?;
        nurbs_curve_from_wit(wit)
    }

    fn make_wire(&self, edges: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(edges.len());
        for edge in edges {
            accesses.push(shape_access(edge)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_wire(&mut live.store, &resources)?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_face(&self, wires: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut leases = Vec::with_capacity(wires.len());
        for wire in wires {
            leases.push(owned(wire)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let mut resources = Vec::with_capacity(leases.len());
            for lease in &leases {
                resources.push(lookup_or_return!(live, token, generation, *lease));
            }
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_face(&mut live.store, &resources)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_shell(&self, faces: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(faces.len());
        for face in faces {
            accesses.push(shape_access(face)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_shell(&mut live.store, &resources)?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_solid(&self, shell: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shell)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_solid(&mut live.store, resource)?;
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_filled_face(&self, edges: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(edges.len());
        for edge in edges {
            accesses.push(shape_access(edge)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_filled_face(&mut live.store, &resources)?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_loft(&self, wires: &[Shape], solid: bool) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut leases = Vec::with_capacity(wires.len());
        for wire in wires {
            leases.push(owned(wire)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let mut resources = Vec::with_capacity(leases.len());
            for lease in &leases {
                resources.push(lookup_or_return!(live, token, generation, *lease));
            }
            let result = live.world.ferrocad_geometry_backend().call_make_loft(
                &mut live.store,
                &resources,
                solid,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_ruled_surface(
        &self,
        first: &Shape,
        second: &Shape,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let first = owned(first)?;
        let second = owned(second)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let a = lookup_or_return!(live, token, generation, first);
            let b = lookup_or_return!(live, token, generation, second);
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_ruled_surface(&mut live.store, a, b)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_pipe(
        &self,
        spine: &Shape,
        profile: &Shape,
        tolerance: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let spine = owned(spine)?;
        let profile = owned(profile)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let a = lookup_or_return!(live, token, generation, spine);
            let b = lookup_or_return!(live, token, generation, profile);
            let result = live.world.ferrocad_geometry_backend().call_make_pipe(
                &mut live.store,
                a,
                b,
                tolerance,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_bspline_edge(
        &self,
        points: &[Vector3],
        periodic: bool,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let points: Vec<WitVec3> = points.iter().map(|point| to_wit_vec3(*point)).collect();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_bspline_edge(&mut live.store, &points, periodic)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_bspline_poles(
        &self,
        poles: &[Vector3],
        degree: i32,
        periodic: bool,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let poles: Vec<WitVec3> = poles.iter().map(|pole| to_wit_vec3(*pole)).collect();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_bspline_poles(&mut live.store, &poles, degree, periodic)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn bspline_surface_face(
        &self,
        rows: &[Vec<Vector3>],
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let rows: Vec<Vec<WitVec3>> = rows
            .iter()
            .map(|row| row.iter().map(|point| to_wit_vec3(*point)).collect())
            .collect();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_bspline_surface_face(&mut live.store, &rows)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_shape_from_mesh(
        &self,
        points: &[Vector3],
        facets: &[[usize; 3]],
        tolerance: f64,
        sew: bool,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let points: Vec<WitVec3> = points.iter().map(|point| to_wit_vec3(*point)).collect();
        let facets: Vec<wit::Triangle> = facets
            .iter()
            .map(|[a, b, c]| wit::Triangle {
                a: *a as u32,
                b: *b as u32,
                c: *c as u32,
            })
            .collect();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_shape_from_mesh(&mut live.store, &points, &facets, tolerance, sew)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_helix(
        &self,
        pitch: f64,
        height: f64,
        radius: f64,
        angle: f64,
        left: bool,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live.world.ferrocad_geometry_backend().call_make_helix(
                &mut live.store,
                pitch,
                height,
                radius,
                angle,
                left,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_thread(
        &self,
        pitch: f64,
        depth: f64,
        height: f64,
        radius: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live.world.ferrocad_geometry_backend().call_make_thread(
                &mut live.store,
                pitch,
                depth,
                height,
                radius,
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_wires(
        &self,
        shape: &Shape,
        op: &str,
        tolerance: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let op = op.to_string();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_make_wires(&mut live.store, resource, &op, tolerance);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn remove_internal_wires(
        &self,
        shape: &Shape,
        minimum_area: f64,
    ) -> Result<(Shape, bool), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_remove_internal_wires(&mut live.store, resource, minimum_area);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?;
        // The WIT surface returns only the cleaned shape; the `performed` flag
        // upstream carries is not exposed, so the host reports `true`.
        Ok((shape, true))
    }

    fn reflect_lines(
        &self,
        shape: &Shape,
        view: Vector3,
        position: Vector3,
        up: Vector3,
        edge_type: &str,
        visible: bool,
        on_shape: bool,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let view = to_wit_vec3(view);
        let position = to_wit_vec3(position);
        let up = to_wit_vec3(up);
        let edge_type = edge_type.to_string();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_reflect_lines(
                    &mut live.store,
                    resource,
                    view,
                    position,
                    up,
                    &edge_type,
                    visible,
                    on_shape,
                );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn fillet_variable(
        &self,
        shape: &Shape,
        edges: &[Shape],
        start_radii: &[f64],
        end_radii: &[f64],
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let mut edges_access = Vec::with_capacity(edges.len());
        for edge in edges {
            edges_access.push(shape_access(edge)?);
        }
        let starts = start_radii.to_vec();
        let ends = end_radii.to_vec();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (edge_resources, edge_temporaries) =
                match resolve_all(live, token, generation, edges_access)? {
                    Ok(pair) => pair,
                    Err(error) => return Ok(Err(error)),
                };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_fillet_variable(&mut live.store, resource, &edge_resources, &starts, &ends);
            drop_temporaries(live, edge_temporaries);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn extrude(&self, shape: &Shape, vector: Vector3) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let vector = to_wit_vec3(vector);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_extrude(
                &mut live.store,
                resource,
                vector,
            );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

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
        let first = shape_access(a)?;
        let second = shape_access(b)?;
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_fuse(
                &mut live.store,
                a,
                b,
                tolerance,
            );
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?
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
        let first = shape_access(a)?;
        let second = shape_access(b)?;
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_cut(
                &mut live.store,
                a,
                b,
                tolerance,
            );
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?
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
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_bounds(&mut live.store, resource)?;
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result.map_err(CallError::Guest).map(|bounds| {
                bounds.map(|WitBounds { min, max }| (from_wit_vec3(min), from_wit_vec3(max)))
            }))
        })
        .ok()
        .flatten()
    }

    fn mass_properties(&self, shape: &Shape) -> Option<MassProperties> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_mass_properties(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|mass| {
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

    fn center_of_mass(&self, shape: &Shape) -> Option<Vector3> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_center_of_mass(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|value| value.map(from_wit_vec3)))
        })
        .ok()
        .flatten()
    }

    // BEGIN GENERATED: host-shape (tools/gen_geometry_wit.py)
    fn static_moments(&self, shape: &Shape) -> Option<[f64; 3]> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_static_moments(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|moments| moments.map(vec3_to_array)))
        })
        .ok()
        .flatten()
    }

    fn inertia_matrix(&self, shape: &Shape) -> Option<Matrix4> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_inertia_matrix(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|matrix| matrix.and_then(mat4_from_wit)))
        })
        .ok()
        .flatten()
    }

    fn principal_properties(&self, shape: &Shape) -> Option<PrincipalProperties> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_principal_properties(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|properties| properties.and_then(principal_from_wit)))
        })
        .ok()
        .flatten()
    }

    fn shape_type(&self, shape: &Shape) -> Option<&'static str> {
        let access = shape_access(shape).ok()?;
        let value: Option<ShapeType> = self
            .call(move |inner| {
                let token = inner.token;
                let generation = inner.generation;
                let live = inner.live.as_mut().expect("ensure_live made one");
                let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                    Ok(pair) => pair,
                    Err(_) => return Ok(None),
                };
                let result = live
                    .world
                    .ferrocad_geometry_backend()
                    .shape()
                    .call_shape_type(&mut live.store, resource);
                if temporary {
                    let _ = resource.resource_drop(&mut live.store);
                }
                result
            })
            .ok()?;
        value.map(|value| match value {
            ShapeType::Compound => "Compound",
            ShapeType::CompSolid => "CompSolid",
            ShapeType::Solid => "Solid",
            ShapeType::Shell => "Shell",
            ShapeType::Face => "Face",
            ShapeType::Wire => "Wire",
            ShapeType::Edge => "Edge",
            ShapeType::Vertex => "Vertex",
            ShapeType::Shape => "Shape",
        })
    }

    fn orientation(&self, shape: &Shape) -> Option<&'static str> {
        let access = shape_access(shape).ok()?;
        let value: Option<Orientation> = self
            .call(move |inner| {
                let token = inner.token;
                let generation = inner.generation;
                let live = inner.live.as_mut().expect("ensure_live made one");
                let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                    Ok(pair) => pair,
                    Err(_) => return Ok(None),
                };
                let result = live
                    .world
                    .ferrocad_geometry_backend()
                    .shape()
                    .call_orientation(&mut live.store, resource);
                if temporary {
                    let _ = resource.resource_drop(&mut live.store);
                }
                result
            })
            .ok()?;
        value.map(|value| match value {
            Orientation::Forward => "Forward",
            Orientation::Reversed => "Reversed",
            Orientation::Internal => "Internal",
            Orientation::External => "External",
        })
    }

    fn relocate(
        &self,
        shape: &Shape,
        placement: &Placement,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let placement = to_wit_placement(placement);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_relocate(&mut live.store, resource, &placement);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn transform(
        &self,
        shape: &Shape,
        matrix: &Matrix4,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let matrix = WitMat4x4 {
            m: matrix.m.to_vec(),
        };
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_transform(&mut live.store, resource, &matrix);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn general_transform(
        &self,
        shape: &Shape,
        matrix: &Matrix4,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let matrix = WitMat4x4 {
            m: matrix.m.to_vec(),
        };
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_general_transform(&mut live.store, resource, &matrix);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn sew(&self, shape: &Shape, tolerance: f64) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_sew(
                &mut live.store,
                resource,
                tolerance,
            );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn reversed(&self, shape: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_reversed(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn edge_first_vertex(&self, shape: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_first_vertex(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn edge_last_vertex(&self, shape: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_last_vertex(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn outer_wire(&self, shape: &Shape) -> Option<Shape> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_outer_wire(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|maybe| maybe.map(|resource| keep_shape(live, token, resource, None, drops))))
        })
        .ok()
        .flatten()
    }

    fn clean(&self, shape: &Shape) -> Option<Shape> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_clean(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|maybe| maybe.map(|resource| keep_shape(live, token, resource, None, drops))))
        })
        .ok()
        .flatten()
    }

    fn refine(&self, shape: &Shape) -> Option<OpResult> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_refine(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|maybe| {
                maybe.map(|resource| {
                    OpResult::new(
                        keep_shape(live, token, resource, None, drops),
                        History::default(),
                    )
                })
            }))
        })
        .ok()
        .flatten()
    }

    fn children(&self, shape: &Shape) -> Vec<Shape> {
        let Ok(access) = shape_access(shape) else {
            return Vec::new();
        };
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_children(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|resources| {
                resources
                    .into_iter()
                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))
                    .collect()
            }))
        })
        .unwrap_or_default()
    }

    fn sub_shapes_of_type(&self, shape: &Shape, kind: &str) -> Vec<Shape> {
        let kind = kind.to_string();
        let Ok(access) = shape_access(shape) else {
            return Vec::new();
        };
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_sub_shapes_of_type(&mut live.store, resource, &kind);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|resources| {
                resources
                    .into_iter()
                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))
                    .collect()
            }))
        })
        .unwrap_or_default()
    }

    fn vertex_point(&self, shape: &Shape) -> Option<Vector3> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_vertex_point(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|value| value.map(from_wit_vec3)))
        })
        .ok()
        .flatten()
    }

    fn line_direction(&self, shape: &Shape) -> Option<Vector3> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_line_direction(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|value| value.map(from_wit_vec3)))
        })
        .ok()
        .flatten()
    }

    fn planar_normal(&self, shape: &Shape) -> Option<Vector3> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_planar_normal(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|value| value.map(from_wit_vec3)))
        })
        .ok()
        .flatten()
    }

    fn optimal_bounds(
        &self,
        shape: &Shape,
        use_triangulation: bool,
        use_tolerance: bool,
    ) -> Option<(Vector3, Vector3)> {
        let access = shape_access(shape).ok()?;
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_optimal_bounds(&mut live.store, resource, use_triangulation, use_tolerance);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|bounds| {
                bounds.map(|WitBounds { min, max }| (from_wit_vec3(min), from_wit_vec3(max)))
            }))
        })
        .ok()
        .flatten()
    }

    fn edge_parameter_range(&self, shape: &Shape) -> Result<(f64, f64), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_parameter_range(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|range| (range.first, range.last)))
        })?)
    }

    fn face_parameter_range(
        &self,
        shape: &Shape,
    ) -> Result<(f64, f64, f64, f64), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_parameter_range(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|bounds| (bounds.u0, bounds.u1, bounds.v0, bounds.v1)))
        })?)
    }

    fn surface_bounds(
        &self,
        shape: &Shape,
    ) -> Result<(f64, f64, f64, f64), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_surface_bounds(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|bounds| (bounds.u0, bounds.u1, bounds.v0, bounds.v1)))
        })?)
    }

    fn surface_periodicity(
        &self,
        shape: &Shape,
    ) -> Result<(bool, bool, f64, f64), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_surface_periodicity(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|periodicity| {
                (
                    periodicity.u_periodic,
                    periodicity.v_periodic,
                    periodicity.u_period,
                    periodicity.v_period,
                )
            }))
        })?)
    }

    fn face_is_part_of_domain(
        &self,
        shape: &Shape,
        u: f64,
        v: f64,
    ) -> Result<bool, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_is_part_of_domain(&mut live.store, resource, u, v);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn edge_value_at(&self, shape: &Shape, t: f64) -> Result<Vector3, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_value_at(&mut live.store, resource, t);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(from_wit_vec3))
        })?)
    }

    fn edge_derivative_at(
        &self,
        shape: &Shape,
        t: f64,
        order: i32,
    ) -> Result<Vector3, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_derivative_at(&mut live.store, resource, t, order);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(from_wit_vec3))
        })?)
    }

    fn edge_curvature_at(&self, shape: &Shape, t: f64) -> Result<f64, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_curvature_at(&mut live.store, resource, t);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn edge_parameter_by_length(
        &self,
        shape: &Shape,
        length: f64,
        tolerance: f64,
    ) -> Result<f64, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_parameter_by_length(&mut live.store, resource, length, tolerance);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn edge_discretize(
        &self,
        shape: &Shape,
        mode: i32,
        value: f64,
        curvature: f64,
        minimum: i32,
        first: f64,
        last: f64,
    ) -> Result<Vec<Vector3>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_discretize(
                    &mut live.store,
                    resource,
                    mode,
                    value,
                    curvature,
                    minimum,
                    first,
                    last,
                );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|points| points.into_iter().map(from_wit_vec3).collect()))
        })?)
    }

    fn face_value_at(
        &self,
        shape: &Shape,
        u: f64,
        v: f64,
    ) -> Result<Vector3, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_value_at(&mut live.store, resource, u, v);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(from_wit_vec3))
        })?)
    }

    fn face_curvature_at(
        &self,
        shape: &Shape,
        u: f64,
        v: f64,
    ) -> Result<(f64, f64), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_curvature_at(&mut live.store, resource, u, v);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|pair| (pair.min, pair.max)))
        })?)
    }

    fn face_derivative_at(
        &self,
        shape: &Shape,
        u: f64,
        v: f64,
        order: i32,
    ) -> Result<(Vector3, Vector3), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_derivative_at(&mut live.store, resource, u, v, order);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|pair| (from_wit_vec3(pair.du), from_wit_vec3(pair.dv))))
        })?)
    }

    fn face_uv_nodes(&self, shape: &Shape) -> Result<Vec<(f64, f64)>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_uv_nodes(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|nodes| nodes.into_iter().map(|uv| (uv.u, uv.v)).collect()))
        })?)
    }

    fn surface_normal(
        &self,
        shape: &Shape,
        u: f64,
        v: f64,
    ) -> Result<Vector3, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_surface_normal(&mut live.store, resource, u, v);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(from_wit_vec3))
        })?)
    }

    fn surface_parameter(
        &self,
        shape: &Shape,
        point: Vector3,
    ) -> Result<(f64, f64), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_surface_parameter(&mut live.store, resource, to_wit_vec3(point));
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|uv| (uv.u, uv.v)))
        })?)
    }

    fn surface_curvature(
        &self,
        shape: &Shape,
        u: f64,
        v: f64,
    ) -> Result<(f64, f64), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_surface_curvature(&mut live.store, resource, u, v);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|pair| (pair.min, pair.max)))
        })?)
    }

    fn global_tolerance(&self, shape: &Shape, mode: i32) -> Result<f64, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_global_tolerance(&mut live.store, resource, mode);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn is_closed(&self, shape: &Shape) -> Result<bool, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_is_closed(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn is_equal(&self, shape: &Shape, other: &Shape) -> Result<bool, ferrocad_geom::GeomError> {
        let first = shape_access(shape)?;
        let second = shape_access(other)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_is_equal(&mut live.store, a, b);
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest))
        })?)
    }

    fn is_partner(&self, shape: &Shape, other: &Shape) -> Result<bool, ferrocad_geom::GeomError> {
        let first = shape_access(shape)?;
        let second = shape_access(other)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_is_partner(&mut live.store, a, b);
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest))
        })?)
    }

    fn dist_to_shape(
        &self,
        shape: &Shape,
        other: &Shape,
    ) -> Result<ShapeDistance, ferrocad_geom::GeomError> {
        let first = shape_access(shape)?;
        let second = shape_access(other)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_dist_to_shape(&mut live.store, a, b);
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|distance| ShapeDistance {
                    distance: distance.distance,
                    first: from_wit_vec3(distance.first),
                    second: from_wit_vec3(distance.second),
                }))
        })?)
    }

    fn to_nurbs(&self, shape: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_to_nurbs(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn complement(&self, shape: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_complement(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn shell_free_edges(&self, shape: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_shell_free_edges(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn face_validate(&self, shape: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_validate(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn fix_shape(
        &self,
        shape: &Shape,
        precision: f64,
        min_tolerance: f64,
        max_tolerance: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_fix_shape(
                    &mut live.store,
                    resource,
                    precision,
                    min_tolerance,
                    max_tolerance,
                );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn connect_edges_to_wires(
        &self,
        shape: &Shape,
        shared: bool,
        tolerance: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_connect_edges_to_wires(&mut live.store, resource, shared, tolerance);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn split_edge(
        &self,
        shape: &Shape,
        parameters: &[f64],
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let parameters = parameters.to_vec();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_split_edge(&mut live.store, resource, &parameters);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn with_orientation(
        &self,
        shape: &Shape,
        orientation: &str,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let orientation = orientation.to_string();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_with_orientation(&mut live.store, resource, &orientation);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn section(&self, shape: &Shape, other: &Shape) -> Result<Shape, ferrocad_geom::GeomError> {
        let first = shape_access(shape)?;
        let second = shape_access(other)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result =
                live.world
                    .ferrocad_geometry_backend()
                    .shape()
                    .call_section(&mut live.store, a, b);
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn slice(
        &self,
        shape: &Shape,
        direction: Vector3,
        distance: f64,
    ) -> Result<Vec<Shape>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_slice(
                &mut live.store,
                resource,
                to_wit_vec3(direction),
                distance,
            );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|resources| {
                resources
                    .into_iter()
                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))
                    .collect()
            }))
        })?)
    }

    fn is_seam(&self, shape: &Shape, other: &Shape) -> Result<bool, ferrocad_geom::GeomError> {
        let first = shape_access(shape)?;
        let second = shape_access(other)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result =
                live.world
                    .ferrocad_geometry_backend()
                    .shape()
                    .call_is_seam(&mut live.store, a, b);
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest))
        })?)
    }

    fn is_inside(
        &self,
        shape: &Shape,
        point: Vector3,
        tolerance: f64,
        check_face: bool,
    ) -> Result<bool, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_is_inside(
                    &mut live.store,
                    resource,
                    to_wit_vec3(point),
                    tolerance,
                    check_face,
                );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn face_normal_at(
        &self,
        shape: &Shape,
        u: f64,
        v: f64,
    ) -> Result<Vector3, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_face_normal_at(&mut live.store, resource, u, v);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(from_wit_vec3))
        })?)
    }

    fn brep_string(&self, shape: &Shape) -> Result<String, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_brep_string(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn dump_string(&self, shape: &Shape) -> Result<String, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_dump_string(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn brep_binary(&self, shape: &Shape) -> Result<Vec<u8>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_brep_binary(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn step_bytes(&self, shape: &Shape) -> Result<Vec<u8>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_step_bytes(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn iges_bytes(&self, shape: &Shape) -> Result<Vec<u8>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_iges_bytes(&mut live.store, resource);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn stl_bytes(
        &self,
        shape: &Shape,
        deflection: f64,
    ) -> Result<Vec<u8>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_stl_bytes(&mut live.store, resource, deflection);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|value| value))
        })?)
    }

    fn tolerance_in(
        &self,
        shape: &Shape,
        minimum: f64,
        maximum: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let kind = to_wit_tolerance_kind(kind);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_tolerance_in(&mut live.store, resource, minimum, maximum, kind);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|resources| {
                resources
                    .into_iter()
                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))
                    .collect()
            }))
        })?)
    }

    fn tolerance_over(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let kind = to_wit_tolerance_kind(kind);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_tolerance_over(&mut live.store, resource, value, kind);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|resources| {
                resources
                    .into_iter()
                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))
                    .collect()
            }))
        })?)
    }

    fn child_shapes_of_type(
        &self,
        shape: &Shape,
        kind: &str,
        avoid: Option<&str>,
    ) -> Result<Vec<Shape>, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let kind = kind.to_string();
        let avoid = avoid.map(str::to_string);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_child_shapes_of_type(&mut live.store, resource, &kind, avoid.as_deref());
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|resources| {
                resources
                    .into_iter()
                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))
                    .collect()
            }))
        })?)
    }

    fn common(
        &self,
        a: &Shape,
        b: &Shape,
        tolerance: f64,
    ) -> Result<OpResult, ferrocad_geom::GeomError> {
        let first = shape_access(a)?;
        let second = shape_access(b)?;
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (a, a_temporary) = match resolve_in_job(live, token, generation, first)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (b, b_temporary) = match resolve_in_job(live, token, generation, second)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_common(
                &mut live.store,
                a,
                b,
                tolerance,
            );
            if a_temporary {
                let _ = a.resource_drop(&mut live.store);
            }
            if b_temporary {
                let _ = b.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?;
        Ok(OpResult::new(shape, History::default()))
    }

    fn chamfer(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        d1: f64,
        d2: Option<f64>,
    ) -> Result<OpResult, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let names: Vec<String> = edges.iter().map(|edge| edge.name.clone()).collect();
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_chamfer(
                &mut live.store,
                resource,
                &names,
                d1,
                d2,
            );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?;
        Ok(OpResult::new(shape, History::default()))
    }

    fn revolve(
        &self,
        shape: &Shape,
        center: Vector3,
        axis: Vector3,
        angle: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let center = to_wit_vec3(center);
        let axis = to_wit_vec3(axis);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_revolve(
                &mut live.store,
                resource,
                center,
                axis,
                angle,
            );
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn general_fuse(
        &self,
        shapes: &[Shape],
        tolerance: f64,
    ) -> Result<(Shape, Vec<Vec<Shape>>), ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(shapes.len());
        for shape in shapes {
            accesses.push(shape_access(shape)?);
        }
        let groups = accesses.len();
        let shape = self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().call_general_fuse(
                &mut live.store,
                &resources,
                tolerance,
            );
            drop_temporaries(live, temporaries);
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?;
        Ok((shape, vec![Vec::new(); groups]))
    }

    fn make_compound(&self, shapes: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(shapes.len());
        for shape in shapes {
            accesses.push(shape_access(shape)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_compound(&mut live.store, &resources);
            drop_temporaries(live, temporaries);
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn from_step_bytes(&self, bytes: &[u8]) -> Result<Shape, ferrocad_geom::GeomError> {
        let bytes = bytes.to_vec();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_from_step_bytes(&mut live.store, &bytes)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn from_brep_string(&self, brep: &str) -> Result<Shape, ferrocad_geom::GeomError> {
        let brep = brep.to_string();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_from_brep_string(&mut live.store, &brep)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn from_brep_binary(&self, bytes: &[u8]) -> Result<Shape, ferrocad_geom::GeomError> {
        let bytes = bytes.to_vec();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_from_brep_binary(&mut live.store, &bytes)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn ancestors(&self, shape: &Shape, element: &ElementRef, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(handle) = shape_handle(shape) else {
            return Vec::new();
        };
        let lease = handle.lease;
        let name = element.name.clone();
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
                .call_ancestors(&mut live.store, resource, &name, kind);
            Ok(result?.map_err(CallError::Guest).map(|names| {
                names
                    .into_iter()
                    .map(|name| ElementRef {
                        shape: Shape::new(HostShape::sub(&handle, &name)),
                        name,
                    })
                    .collect()
            }))
        })
        .unwrap_or_default()
    }

    fn continuity(&self, shape: &Shape, a: &ElementRef, b: &ElementRef) -> Option<Continuity> {
        let access = shape_access(shape).ok()?;
        let a = a.name.clone();
        let b = b.name.clone();
        let value: Option<WitContinuity> = self
            .call(move |inner| {
                let token = inner.token;
                let generation = inner.generation;
                let live = inner.live.as_mut().expect("ensure_live made one");
                let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                    Ok(pair) => pair,
                    Err(_) => return Ok(None),
                };
                let result = live
                    .world
                    .ferrocad_geometry_backend()
                    .shape()
                    .call_continuity(&mut live.store, resource, &a, &b);
                if temporary {
                    let _ = resource.resource_drop(&mut live.store);
                }
                result
            })
            .ok()?;
        value.map(from_wit_continuity)
    }

    fn make_sphere(&self, radius: f64, center: Vector3) -> Result<Shape, ferrocad_geom::GeomError> {
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live.world.ferrocad_geometry_backend().call_make_sphere(
                &mut live.store,
                radius,
                to_wit_vec3(center),
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_cylinder(
        &self,
        radius: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live.world.ferrocad_geometry_backend().call_make_cylinder(
                &mut live.store,
                radius,
                height,
                to_wit_vec3(base),
                to_wit_vec3(direction),
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_cone(
        &self,
        radius1: f64,
        radius2: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live.world.ferrocad_geometry_backend().call_make_cone(
                &mut live.store,
                radius1,
                radius2,
                height,
                to_wit_vec3(base),
                to_wit_vec3(direction),
            )?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_vertex(&self, point: Vector3) -> Result<Shape, ferrocad_geom::GeomError> {
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_vertex(&mut live.store, to_wit_vec3(point))?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }
    // END GENERATED: host-shape

    fn make_thickness(
        &self,
        shape: &Shape,
        closing_faces: &[Shape],
        thickness: f64,
        tolerance: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let mut faces_access = Vec::with_capacity(closing_faces.len());
        for face in closing_faces {
            faces_access.push(shape_access(face)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (resources, temporaries) = match resolve_all(live, token, generation, faces_access)?
            {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_make_thickness(&mut live.store, resource, &resources, thickness, tolerance);
            drop_temporaries(live, temporaries);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_offset(
        &self,
        shape: &Shape,
        distance: f64,
        join: i32,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_make_offset(&mut live.store, resource, distance, join)?;
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn add_wire_to_face(
        &self,
        face: &Shape,
        wire: &Shape,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let accesses = vec![shape_access(face)?, shape_access(wire)?];
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_add_wire_to_face(&mut live.store, resources[0], resources[1])?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn defeature(&self, shape: &Shape, faces: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let mut faces_access = Vec::with_capacity(faces.len());
        for face in faces {
            faces_access.push(shape_access(face)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (resources, temporaries) = match resolve_all(live, token, generation, faces_access)?
            {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_defeature(&mut live.store, resource, &resources);
            drop_temporaries(live, temporaries);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn project(&self, shape: &Shape, tools: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let mut tools_access = Vec::with_capacity(tools.len());
        for tool in tools {
            tools_access.push(shape_access(tool)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let (resources, temporaries) = match resolve_all(live, token, generation, tools_access)?
            {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live.world.ferrocad_geometry_backend().shape().call_project(
                &mut live.store,
                resource,
                &resources,
            );
            drop_temporaries(live, temporaries);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn project_shape(
        &self,
        target: &Shape,
        tool: &Shape,
        direction: Vector3,
        parallel: bool,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let accesses = vec![shape_access(target)?, shape_access(tool)?];
        let direction = to_wit_vec3(direction);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_project_shape(
                    &mut live.store,
                    resources[0],
                    resources[1],
                    direction,
                    parallel,
                )?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_evolved(
        &self,
        spine: &Shape,
        profile: &Shape,
        join: i32,
        axe_profile: bool,
        solid: bool,
        profile_on_spine: bool,
        tolerance: f64,
    ) -> Result<Shape, ferrocad_geom::GeomError> {
        let accesses = vec![shape_access(spine)?, shape_access(profile)?];
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_make_evolved(
                    &mut live.store,
                    resources[0],
                    resources[1],
                    join,
                    axe_profile,
                    solid,
                    profile_on_spine,
                    tolerance,
                )?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn fix_tolerance(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<(), ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let kind = to_wit_tolerance_kind(kind);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_fix_tolerance(&mut live.store, resource, value, kind)?;
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result.map_err(CallError::Guest).map(|()| ()))
        })?)
    }

    fn limit_tolerance(
        &self,
        shape: &Shape,
        tmin: f64,
        tmax: f64,
        kind: ToleranceKind,
    ) -> Result<bool, ferrocad_geom::GeomError> {
        let access = shape_access(shape)?;
        let kind = to_wit_tolerance_kind(kind);
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_limit_tolerance(&mut live.store, resource, tmin, tmax, kind)?;
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result.map_err(CallError::Guest))
        })?)
    }

    fn edge_center_of_curvature_at(
        &self,
        edge: &Shape,
        t: f64,
    ) -> Result<Vector3, ferrocad_geom::GeomError> {
        let access = shape_access(edge)?;
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_edge_center_of_curvature_at(&mut live.store, resource, t)?;
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result.map_err(CallError::Guest).map(from_wit_vec3))
        })?)
    }

    fn make_comp_solid(&self, shapes: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(shapes.len());
        for shape in shapes {
            accesses.push(shape_access(shape)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_comp_solid(&mut live.store, &resources)?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_shell_from_wires(&self, shapes: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(shapes.len());
        for shape in shapes {
            accesses.push(shape_access(shape)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_shell_from_wires(&mut live.store, &resources)?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn make_faces(&self, shapes: &[Shape]) -> Result<Shape, ferrocad_geom::GeomError> {
        let mut accesses = Vec::with_capacity(shapes.len());
        for shape in shapes {
            accesses.push(shape_access(shape)?);
        }
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resources, temporaries) = match resolve_all(live, token, generation, accesses)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_make_faces(&mut live.store, &resources)?;
            drop_temporaries(live, temporaries);
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn from_iges_bytes(&self, bytes: &[u8]) -> Result<Shape, ferrocad_geom::GeomError> {
        let bytes = bytes.to_vec();
        Ok(self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_from_iges_bytes(&mut live.store, &bytes)?;
            Ok(result
                .map_err(CallError::Guest)
                .map(|resource| keep_shape(live, token, resource, None, drops)))
        })?)
    }

    fn null_shape(&self) -> Option<Shape> {
        self.guest(move |inner| {
            let token = inner.token;
            let drops = Arc::clone(&inner.drops);
            let live = inner.live.as_mut().expect("ensure_live made one");
            let result = live
                .world
                .ferrocad_geometry_backend()
                .call_null_shape(&mut live.store)?;
            Ok(Ok(result.map(|resource| {
                keep_shape(live, token, resource, None, drops)
            })))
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
        let Ok(access) = shape_access(shape) else {
            return Vec::new();
        };
        // The sub-shape views this method hands out stay rooted at the shape the
        // caller passed, so enumerating the faces of a view (as `single_solid`
        // does after a fillet) re-roots at the view's parent rather than failing.
        let parent_handle = match &access {
            ShapeAccess::Owned(handle) => Arc::clone(handle),
            ShapeAccess::Sub { parent, .. } => Arc::clone(parent),
        };
        let kind = to_wit_element_kind(kind);
        self.guest(move |inner| {
            let token = inner.token;
            let generation = inner.generation;
            let live = inner.live.as_mut().expect("ensure_live made one");
            let (resource, temporary) = match resolve_in_job(live, token, generation, access)? {
                Ok(pair) => pair,
                Err(error) => return Ok(Err(error)),
            };
            let result = live
                .world
                .ferrocad_geometry_backend()
                .shape()
                .call_elements(&mut live.store, resource, kind);
            if temporary {
                let _ = resource.resource_drop(&mut live.store);
            }
            Ok(result?.map_err(CallError::Guest).map(|names| {
                names
                    .into_iter()
                    .map(|name| ElementRef {
                        shape: Shape::new(HostShape::sub(&parent_handle, &name)),
                        name,
                    })
                    .collect()
            }))
        })
        .unwrap_or_default()
    }

    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape> {
        let handle = shape_handle(shape).ok()?;
        let lease = handle.lease;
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
                        parent_handle: Arc::clone(&handle),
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
            let parent = lookup_or_return!(live, token, generation, origin.parent_handle.lease);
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
