// wasm-audit: native-only — the desktop Wasmtime host owns a std thread; the
// browser uses the main-thread jco bridge instead.

//! Desktop Wasmtime host for the OCCT wasm kernel (spec §4).
//!
//! Layer 3B: a pure-Rust peer of the native `ferrocad_occt` backend behind
//! `dyn GeometryBackend`. It links neither C++ nor OCCT; it loads the guest
//! `.wasm` as bytes and forwards `alloc`/`dealloc`/`invoke`.
//!
//! One process-wide [`wasmtime::Engine`] with SIMD, epoch interruption and the
//! built-in AOT cache; a dedicated OS thread owns the [`Store`](wasmtime::Store)
//! and receives [`Command`]s over a channel. [`OcctWasmBackend`] is the
//! [`GeometryBackend`] the application installs.
//!
//! The host trait is intentionally **not** `Send`: browser instances are
//! worker-confined, and the same shape keeps both hosts honest. Cross-thread
//! traffic happens above it, through the command channel.
//!
//! **Fault containment.** A guest trap, a host-call panic, or a closed channel is
//! fatal to the instance but never to FerroCAD: `OcctWasmBackend::call` retires
//! the worker and advances a generation counter, and the next call transparently
//! spawns a fresh instance. Every shape remembers the generation it was leased
//! under; after a respawn a stale handle is rejected with
//! [`HostError::StaleShape`] rather than forwarded to the new arena (whose ids
//! may collide). Rehydrating those shapes from the document is the caller's job.
//! On desktop this also makes an OCCT `SIGSEGV` impossible: the fault becomes a
//! `wasmtime` trap, which is a recoverable error here, not a process abort.
//!
//! Current coverage: box, fuse/cut, fillet, tessellation, element enumeration
//! and resolution, BRep and STEP round-trips, placement/relocation, and the
//! measurement reads (bounds, optimal bounds, mass properties, static moments,
//! inertia).

#![cfg(not(target_arch = "wasm32"))]

use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use ferrocad_curves::{EdgeCurve, NurbsCurve};
use ferrocad_geom::{
    Bspline2dData, BsplineEdit, BsplineSurfaceData, Capabilities, Continuity, ElementKind,
    ElementRef, FailureKind, GeomError, GeometryBackend, History, InvalidReason, MassProperties,
    OpResult, PrincipalProperties, Shape, ShapeDistance, SurfaceData, SurfaceSpec, Tessellation,
    TessellationOptions, ToleranceKind, UnsupportedOperation,
};
use ferrocad_occt_artifacts::KernelManifest;
use ferrocad_occt_wasm_abi::{self as abi, WireDecode, WireEncode};
use ferrocad_types::{Matrix4, Vector3};

mod wasmtime_host;

use wasmtime_host::WasmtimeHost;

/// A host-side failure.
#[derive(Debug)]
pub enum HostError {
    /// The module could not be compiled or instantiated.
    Instantiate(String),
    /// The worker thread could not start or died during initialization.
    Worker(String),
    /// The worker channel is gone.
    Closed,
    /// The guest trapped.
    Trap(String),
    /// A host-side call panicked; the kernel instance is no longer usable.
    Panic(String),
    /// A linear-memory access failed.
    Memory(String),
    /// The guest reported a kernel error.
    Kernel(String),
    /// The guest rejected the input before the kernel ran; `what` is the
    /// backend's own diagnostic label.
    GuestInvalid { what: String, message: String },
    /// The guest's kernel reported `NotDone` or raised. `exception` tells the
    /// two apart; both classify as a kernel failure.
    GuestKernel {
        operation: String,
        message: String,
        exception: bool,
    },
    /// The guest produced a malformed response.
    Protocol(&'static str),
    /// The guest does not implement the requested opcode (a newer host, older
    /// `.wasm`). Mapped to [`ferrocad_geom::UnsupportedOperation`].
    Unsupported(&'static str),
    /// A shape belongs to a previous kernel instance (after a respawn).
    StaleShape,
    /// A shape came from another backend.
    WrongBackend,
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Instantiate(message) => write!(f, "wasm instantiation failed: {message}"),
            Self::Worker(message) => write!(f, "kernel worker failed: {message}"),
            Self::Closed => f.write_str("kernel worker is not running"),
            Self::Trap(message) => write!(f, "kernel trapped: {message}"),
            Self::Panic(message) => write!(f, "kernel host panicked: {message}"),
            Self::Memory(message) => write!(f, "kernel memory access failed: {message}"),
            Self::Kernel(message) => write!(f, "kernel error: {message}"),
            Self::GuestInvalid { message, .. } => write!(f, "{message}"),
            Self::GuestKernel { message, .. } => write!(f, "kernel error: {message}"),
            Self::Protocol(message) => write!(f, "kernel protocol error: {message}"),
            Self::Unsupported(name) => {
                write!(f, "the kernel does not support the {name} operation")
            }
            Self::StaleShape => {
                f.write_str("shape belongs to a previous kernel instance; rehydrate it")
            }
            Self::WrongBackend => f.write_str("shape does not belong to the wasm kernel"),
        }
    }
}

impl std::error::Error for HostError {}

pub type HostResult<T> = Result<T, HostError>;

// ---------------------------------------------------------------------------
// Finding the packaged kernel
// ---------------------------------------------------------------------------

/// The module filename `tools/package-kernel.sh` writes.
pub const KERNEL_WASM: &str = "ferrocad_occt_wasm.wasm";
/// The manifest `tools/package-kernel.sh` writes beside the module.
pub const KERNEL_MANIFEST: &str = "manifest-kernel-wasm32-unknown-unknown.json";
/// A directory holding the pair (`target/kernel` in a checkout).
pub const KERNEL_DIR_ENV: &str = "FERROCAD_KERNEL_DIR";
/// The module itself, named explicitly (the manifest is inferred beside it unless
/// [`KERNEL_MANIFEST_ENV`] says otherwise).
pub const KERNEL_WASM_ENV: &str = "FERROCAD_KERNEL_WASM";
/// The manifest named explicitly, beside [`KERNEL_WASM_ENV`].
pub const KERNEL_MANIFEST_ENV: &str = "FERROCAD_KERNEL_MANIFEST";

/// A verified manifest/artifact pair on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelFiles {
    pub manifest: std::path::PathBuf,
    pub wasm: std::path::PathBuf,
}

impl KernelFiles {
    /// The pair in `dir`, when both files are there.
    pub fn in_dir(dir: impl AsRef<std::path::Path>) -> Option<Self> {
        let dir = dir.as_ref();
        let wasm = dir.join(KERNEL_WASM);
        let manifest = dir.join(KERNEL_MANIFEST);
        (wasm.is_file() && manifest.is_file()).then_some(Self { manifest, wasm })
    }

    /// The pair `FERROCAD_KERNEL_WASM` names, if it does.
    ///
    /// The manifest defaults to [`KERNEL_MANIFEST`] in the module's directory. The
    /// files are not checked here: an explicit selection that is wrong should say so
    /// through [`OcctWasmBackend::from_verified_path`], not be silently ignored.
    pub fn from_env() -> Option<Self> {
        let wasm = std::path::PathBuf::from(std::env::var_os(KERNEL_WASM_ENV)?);
        let manifest = match std::env::var_os(KERNEL_MANIFEST_ENV) {
            Some(path) => std::path::PathBuf::from(path),
            None => wasm.parent()?.join(KERNEL_MANIFEST),
        };
        Some(Self { manifest, wasm })
    }
}

/// The directories searched for a packaged kernel, most specific first.
///
/// 1. `FERROCAD_KERNEL_DIR` — an explicit directory, for a harness or an installer.
/// 2. `target/kernel` relative to the working directory — where
///    `tools/package-kernel.sh` writes in a development checkout.
/// 3. `kernel/`, `lib/ferrocad/kernel/` and the executable's own directory — where a
///    package puts it.
/// 4. `kernel/` one and two directories above the executable, so a test binary in
///    `target/debug/deps/` finds the checkout's `target/kernel` too.
///
/// The order is deliberate: an explicit setting wins, then the working directory, then
/// the installed layout. A rebuild in `target/kernel` therefore takes effect without
/// moving files.
pub fn search_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os(KERNEL_DIR_ENV) {
        dirs.push(std::path::PathBuf::from(dir));
    }
    dirs.push(std::path::PathBuf::from("target/kernel"));
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        dirs.push(bin.join("kernel"));
        dirs.push(bin.join("lib").join("ferrocad").join("kernel"));
        // The packaged layout: `usr/bin/<exe>` with `usr/lib/ferrocad/kernel`, or
        // `<app>/bin/<exe>` with `<app>/lib/ferrocad/kernel` (the Windows zip).
        if let Some(prefix) = bin.parent() {
            dirs.push(prefix.join("lib").join("ferrocad").join("kernel"));
        }
        dirs.push(bin.to_path_buf());
        let mut up = bin.parent();
        for _ in 0..2 {
            let Some(dir) = up else { break };
            dirs.push(dir.join("kernel"));
            up = dir.parent();
        }
    }
    dirs
}

/// The first kernel pair present: [`KernelFiles::from_env`] first, then
/// [`search_dirs`].
pub fn locate() -> Option<KernelFiles> {
    KernelFiles::from_env().or_else(|| search_dirs().into_iter().find_map(KernelFiles::in_dir))
}

/// Worker-confined WASM module runner (intentionally `!Send`).
///
/// Cross-thread communication happens above this trait via channels or
/// `postMessage`.
pub trait WasmModuleHost {
    fn alloc(&mut self, len: u32) -> HostResult<u32>;
    fn dealloc(&mut self, ptr: u32, len: u32);
    fn write_bytes(&mut self, ptr: u32, data: &[u8]) -> HostResult<()>;
    fn read_bytes(&self, ptr: u32, len: u32) -> HostResult<Vec<u8>>;
    fn invoke(&mut self, op_id: u32, req_ptr: u32, req_len: u32) -> HostResult<(u32, u32)>;
}

enum Command {
    Invoke {
        op: u32,
        request: Vec<u8>,
        reply: mpsc::SyncSender<HostResult<Vec<u8>>>,
    },
    DropShape(u32),
    Shutdown,
}

struct WorkerState {
    commands: Option<mpsc::Sender<Command>>,
    worker: Option<JoinHandle<()>>,
    generation: u64,
}

/// The application-facing backend. Cheap to share behind `Arc`.
pub struct OcctWasmBackend {
    engine: Arc<wasmtime::Engine>,
    module: Arc<wasmtime::Module>,
    state: Mutex<WorkerState>,
    /// Per-backend identity. Every backend starts at generation 1, so the
    /// generation alone cannot tell two backends apart; a shape carries this
    /// token and `shape_id` compares it before the generation.
    token: Arc<()>,
}

impl OcctWasmBackend {
    /// Compile `module` and start the kernel worker.
    pub fn from_bytes(module: &[u8]) -> HostResult<Self> {
        let engine = Arc::new(engine()?);
        let module = Arc::new(
            wasmtime::Module::new(&engine, module)
                .map_err(|error| HostError::Instantiate(error.to_string()))?,
        );
        let (commands, worker) = spawn_worker(&engine, &module)?;
        Ok(Self {
            engine,
            module,
            state: Mutex::new(WorkerState {
                commands: Some(commands),
                worker: Some(worker),
                generation: 1,
            }),
            token: Arc::new(()),
        })
    }

    /// Load a `.wasm` module from disk.
    pub fn from_path(path: impl AsRef<std::path::Path>) -> HostResult<Self> {
        let bytes = std::fs::read(path)
            .map_err(|error| HostError::Instantiate(format!("read module: {error}")))?;
        Self::from_bytes(&bytes)
    }

    /// Verify `wasm` against `manifest`, then start the kernel.
    pub fn from_verified(manifest: &KernelManifest, wasm: &[u8]) -> HostResult<Self> {
        manifest
            .verify_wasm(wasm)
            .map_err(|error| HostError::Instantiate(error.to_string()))?;
        Self::from_bytes(wasm)
    }

    /// Load the kernel packaged for this build, if one is present.
    ///
    /// `Ok(None)` means no artifact was found (a checkout without
    /// `tools/package-kernel.sh`, a package built before the kernel shipped); the
    /// caller decides the fallback. A pair that *is* present but fails verification
    /// is an `Err` — a swapped or stale artifact should not be mistaken for a missing
    /// one.
    pub fn from_located() -> HostResult<Option<Self>> {
        match locate() {
            Some(files) => Self::from_verified_path(files.manifest, files.wasm).map(Some),
            None => Ok(None),
        }
    }

    /// Read and verify a manifest/artifact pair, then start the kernel.
    pub fn from_verified_path(
        manifest_path: impl AsRef<std::path::Path>,
        wasm_path: impl AsRef<std::path::Path>,
    ) -> HostResult<Self> {
        let manifest = KernelManifest::from_file(manifest_path.as_ref())
            .map_err(|error| HostError::Instantiate(error.to_string()))?;
        let wasm = std::fs::read(wasm_path.as_ref())
            .map_err(|error| HostError::Instantiate(format!("read module: {error}")))?;
        Self::from_verified(&manifest, &wasm)
    }

    /// Send a raw opcode and map a guest "unknown op" to
    /// [`ferrocad_geom::UnsupportedOperation`].
    ///
    /// This is the unknown-opcode conformance seam; normal callers use the
    /// `GeometryBackend` methods.
    pub fn invoke_raw(&self, op: u32, request: &[u8]) -> Result<Vec<u8>, GeomError> {
        self.call_raw(op, request).map_err(to_geom)
    }

    /// Abort a hung operation. Epoch interruption is a wasm trap: the process
    /// survives, the worker retires, and the next call starts a fresh instance.
    /// Shapes from the old instance become stale and must be rehydrated.
    pub fn cancel(&self) {
        self.engine.increment_epoch();
    }

    fn state(&self) -> std::sync::MutexGuard<'_, WorkerState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start a worker if the current one retired.
    fn ensure_worker(
        state: &mut WorkerState,
        engine: &Arc<wasmtime::Engine>,
        module: &Arc<wasmtime::Module>,
    ) -> HostResult<mpsc::Sender<Command>> {
        if let Some(commands) = &state.commands {
            return Ok(commands.clone());
        }
        if let Some(worker) = state.worker.take() {
            let _ = worker.join();
        }
        let (commands, worker) = spawn_worker(engine, module)?;
        state.generation = state.generation.wrapping_add(1);
        state.commands = Some(commands.clone());
        state.worker = Some(worker);
        Ok(commands)
    }

    /// Send a raw opcode. Only the unknown-opcode conformance seam and the
    /// crate's own worker path use this; typed callers go through [`Self::exchange`].
    fn call_raw(&self, op: u32, request: &[u8]) -> HostResult<Vec<u8>> {
        let (commands, generation) = {
            let mut state = self.state();
            let commands = Self::ensure_worker(&mut state, &self.engine, &self.module)?;
            (commands, state.generation)
        };
        let (reply, response) = mpsc::sync_channel(1);
        let result = if commands
            .send(Command::Invoke {
                op,
                request: request.to_vec(),
                reply,
            })
            .is_err()
        {
            Err(HostError::Closed)
        } else {
            response.recv().map_err(|_| HostError::Closed)?
        };
        match result {
            Ok(response) => Ok(response),
            Err(error) => {
                if is_fatal(&error) {
                    self.retire(generation);
                }
                Err(error)
            }
        }
    }

    /// Retire a worker after a fatal error. Generation-guarded so a concurrent
    /// caller cannot retire a replacement worker.
    ///
    /// The generation is advanced here, so every shape leased from the dead
    /// instance immediately becomes [`HostError::StaleShape`]. The worker is
    /// woken with `Shutdown` before the join: otherwise it would sit blocked on
    /// `recv` and the join would hang until the channel closed.
    fn retire(&self, generation: u64) {
        let mut state = self.state();
        if state.generation != generation {
            return;
        }
        if let Some(commands) = state.commands.take() {
            let _ = commands.send(Command::Shutdown);
        }
        if let Some(worker) = state.worker.take() {
            let _ = worker.join();
        }
        state.generation = state.generation.wrapping_add(1);
    }

    fn shape(&self, id: u32) -> Shape {
        let state = self.state();
        Shape::new(WasmShape::new(
            id,
            state.commands.as_ref(),
            state.generation,
            Arc::clone(&self.token),
        ))
    }

    fn shape_id(&self, shape: &Shape) -> HostResult<u32> {
        let shape = shape
            .downcast_ref::<WasmShape>()
            .ok_or(HostError::WrongBackend)?;
        // The token check comes first: two backends both start at generation 1,
        // so a generation-only check would accept the other backend's shape.
        if !Arc::ptr_eq(shape.token(), &self.token) {
            return Err(HostError::WrongBackend);
        }
        if shape.generation() != self.state().generation {
            return Err(HostError::StaleShape);
        }
        Ok(shape.id())
    }

    /// The wire code for an element kind (`ElementKindWire`).
    fn kind_code(kind: ElementKind) -> u8 {
        match kind {
            ElementKind::Solid => 0,
            ElementKind::Shell => 1,
            ElementKind::Face => 2,
            ElementKind::Wire => 3,
            ElementKind::Edge => 4,
            ElementKind::Vertex => 5,
        }
    }

    /// The wire form of a grid of points (surface poles or samples).
    fn grid(rows: &[Vec<Vector3>]) -> Vec<Vec<[f64; 3]>> {
        rows.iter()
            .map(|row| {
                row.iter()
                    .map(|point| [point.x, point.y, point.z])
                    .collect()
            })
            .collect()
    }

    /// The arena ids of `shapes`, in call order (the list-request form).
    fn shape_ids(&self, shapes: &[Shape]) -> Result<Vec<u32>, GeomError> {
        shapes
            .iter()
            .map(|shape| self.shape_id(shape).map_err(to_geom))
            .collect()
    }

    /// The only way to talk to the guest: encode a typed request, send
    /// [`abi::KernelOp::ID`], and decode the typed response.
    ///
    /// `call_raw` stays private, so no caller can bypass [`abi::WireEncode`] /
    /// [`abi::WireDecode`] with hand-built bytes or a raw [`abi::Reader`].
    pub fn exchange<O: abi::KernelOp>(&self, request: &O::Request) -> HostResult<O::Response> {
        let response = self.call_raw(O::ID, &request.encode())?;
        O::Response::decode(&response).map_err(protocol)
    }
}

fn spawn_worker(
    engine: &Arc<wasmtime::Engine>,
    module: &Arc<wasmtime::Module>,
) -> HostResult<(mpsc::Sender<Command>, JoinHandle<()>)> {
    let (commands, receiver) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let worker_engine = Arc::clone(engine);
    let worker_module = Arc::clone(module);
    let worker = std::thread::Builder::new()
        .name("fc-occt-wasm".to_string())
        .spawn(move || worker_loop(worker_engine, worker_module, receiver, ready_tx))
        .map_err(|error| HostError::Worker(error.to_string()))?;
    ready_rx
        .recv()
        .map_err(|_| HostError::Worker("worker exited during initialization".to_string()))??;
    Ok((commands, worker))
}

impl Drop for OcctWasmBackend {
    fn drop(&mut self) {
        // A hung call must not make the backend un-droppable.
        self.engine.increment_epoch();
        let mut state = self.state();
        if let Some(commands) = state.commands.take() {
            let _ = commands.send(Command::Shutdown);
        }
        if let Some(worker) = state.worker.take() {
            let _ = worker.join();
        }
    }
}

impl GeometryBackend for OcctWasmBackend {
    fn make_box(&self, length: f64, width: f64, height: f64) -> Result<Shape, GeomError> {
        let request = abi::MakeBoxRequest {
            length,
            width,
            height,
        };
        let id = self.exchange::<abi::MakeBox>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn tessellate(
        &self,
        shape: &Shape,
        options: &TessellationOptions,
    ) -> Result<Tessellation, GeomError> {
        let request = abi::TessellateRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            linear: options.linear_deflection,
            angular: options.angular_deflection,
            relative: options.relative,
        };
        let abi::Mesh(mesh) = self
            .exchange::<abi::Tessellate>(&request)
            .map_err(to_geom)?;
        Ok(mesh)
    }

    fn fuse(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let request = abi::BinaryRequest {
            a: self.shape_id(a).map_err(to_geom)?,
            b: self.shape_id(b).map_err(to_geom)?,
            tolerance,
        };
        let id = self.exchange::<abi::Fuse>(&request).map_err(to_geom)?;
        Ok(OpResult::new(self.shape(id.id), History::default()))
    }

    fn cut(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let request = abi::BinaryRequest {
            a: self.shape_id(a).map_err(to_geom)?,
            b: self.shape_id(b).map_err(to_geom)?,
            tolerance,
        };
        let id = self.exchange::<abi::Cut>(&request).map_err(to_geom)?;
        Ok(OpResult::new(self.shape(id.id), History::default()))
    }

    fn fillet(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, GeomError> {
        let request = abi::FilletRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            edges: edges.iter().map(|edge| edge.name.clone()).collect(),
            radius,
        };
        let id = self.exchange::<abi::Fillet>(&request).map_err(to_geom)?;
        Ok(OpResult::new(self.shape(id.id), History::default()))
    }

    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape> {
        let request = abi::ResolveRequest {
            shape: self.shape_id(shape).ok()?,
            name: name.to_string(),
        };
        let resolved = self.exchange::<abi::Resolve>(&request).ok()?;
        resolved.map(|id| self.shape(id.id))
    }

    fn place(
        &self,
        shape: &Shape,
        placement: &ferrocad_types::Placement,
    ) -> Result<Shape, GeomError> {
        let request = abi::PlaceRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            placement: abi::PlacementWire::from_placement(placement),
        };
        let id = self.exchange::<abi::Place>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn relocate(
        &self,
        shape: &Shape,
        placement: &ferrocad_types::Placement,
    ) -> Result<Shape, GeomError> {
        let request = abi::PlaceRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            placement: abi::PlacementWire::from_placement(placement),
        };
        let id = self.exchange::<abi::Relocate>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn transform(&self, shape: &Shape, matrix: &Matrix4) -> Result<Shape, GeomError> {
        let request = abi::TransformRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            matrix: matrix.m,
        };
        let moved = self.exchange::<abi::Transform>(&request).map_err(to_geom)?;
        Ok(self.shape(moved.id))
    }

    fn mass_properties(&self, shape: &Shape) -> Option<MassProperties> {
        let id = self.shape_id(shape).ok()?;
        let mass = self
            .exchange::<abi::MassProperties>(&abi::ShapeId { id })
            .ok()?;
        mass.map(Into::into)
    }

    fn center_of_mass(&self, shape: &Shape) -> Option<Vector3> {
        let id = self.shape_id(shape).ok()?;
        let point = self
            .exchange::<abi::CenterOfMass>(&abi::ShapeId { id })
            .ok()?;
        point.map(|point| Vector3::new(point.0[0], point.0[1], point.0[2]))
    }

    fn bounds(&self, shape: &Shape) -> Option<(Vector3, Vector3)> {
        let id = self.shape_id(shape).ok()?;
        let bounds = self.exchange::<abi::Bounds>(&abi::ShapeId { id }).ok()?;
        bounds.map(Into::into)
    }

    fn static_moments(&self, shape: &Shape) -> Option<[f64; 3]> {
        let id = self.shape_id(shape).ok()?;
        let moments = self
            .exchange::<abi::StaticMoments>(&abi::ShapeId { id })
            .ok()?;
        moments.map(Into::into)
    }

    fn inertia_matrix(&self, shape: &Shape) -> Option<Matrix4> {
        let id = self.shape_id(shape).ok()?;
        let inertia = self
            .exchange::<abi::InertiaMatrix>(&abi::ShapeId { id })
            .ok()?;
        inertia.map(Into::into)
    }

    fn optimal_bounds(
        &self,
        shape: &Shape,
        use_triangulation: bool,
        use_tolerance: bool,
    ) -> Option<(Vector3, Vector3)> {
        let request = abi::OptimalBoundsRequest {
            shape: self.shape_id(shape).ok()?,
            use_triangulation,
            use_tolerance,
        };
        let bounds = self.exchange::<abi::OptimalBounds>(&request).ok()?;
        bounds.map(Into::into)
    }

    fn element_kind(&self, shape: &Shape) -> Option<ElementKind> {
        let id = self.shape_id(shape).ok()?;
        let kind = self
            .exchange::<abi::ElementKind>(&abi::ShapeId { id })
            .ok()?;
        kind.and_then(|kind| kind_from_code(kind.0))
    }

    fn is_degenerate(&self, shape: &Shape) -> Result<bool, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        self.exchange::<abi::IsDegenerate>(&abi::ShapeId { id })
            .map_err(to_geom)
    }

    fn is_closed(&self, shape: &Shape) -> Result<bool, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        self.exchange::<abi::IsClosed>(&abi::ShapeId { id })
            .map_err(to_geom)
    }

    fn is_seam(&self, edge: &Shape, face: &Shape) -> Result<bool, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(edge).map_err(to_geom)?,
            b: self.shape_id(face).map_err(to_geom)?,
        };
        self.exchange::<abi::IsSeam>(&request).map_err(to_geom)
    }

    fn is_infinite(&self, shape: &Shape) -> bool {
        let Ok(id) = self.shape_id(shape) else {
            return false;
        };
        self.exchange::<abi::IsInfinite>(&abi::ShapeId { id })
            .unwrap_or(false)
    }

    fn shape_tolerance(&self, shape: &Shape) -> Result<f64, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        self.exchange::<abi::ShapeTolerance>(&abi::ShapeId { id })
            .map_err(to_geom)
    }

    fn edge_parameter_range(&self, edge: &Shape) -> Result<(f64, f64), GeomError> {
        let id = self.shape_id(edge).map_err(to_geom)?;
        let range = self
            .exchange::<abi::EdgeParameterRange>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok((range.first, range.last))
    }

    fn face_parameter_range(&self, face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        let id = self.shape_id(face).map_err(to_geom)?;
        let bounds = self
            .exchange::<abi::FaceParameterRange>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok((bounds.u0, bounds.u1, bounds.v0, bounds.v1))
    }

    fn shape_hash(&self, shape: &Shape) -> Result<u64, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        self.exchange::<abi::ShapeHash>(&abi::ShapeId { id })
            .map_err(to_geom)
    }

    fn outer_wire(&self, shape: &Shape) -> Option<Shape> {
        let id = self.shape_id(shape).ok()?;
        let wire = self.exchange::<abi::OuterWire>(&abi::ShapeId { id }).ok()?;
        wire.map(|wire| self.shape(wire.id))
    }

    fn children(&self, shape: &Shape) -> Vec<Shape> {
        let Ok(id) = self.shape_id(shape) else {
            return Vec::new();
        };
        let Ok(children) = self.exchange::<abi::Children>(&abi::ShapeId { id }) else {
            return Vec::new();
        };
        children
            .into_iter()
            .map(|child| self.shape(child.id))
            .collect()
    }

    fn count_sub_shapes(&self, shape: &Shape, kind: &str) -> Result<usize, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let request = abi::SubShapeCountRequest {
            shape: id,
            kind: kind.to_string(),
        };
        let count = self
            .exchange::<abi::CountSubShapes>(&request)
            .map_err(to_geom)?;
        Ok(count as usize)
    }

    fn clean(&self, shape: &Shape) -> Option<Shape> {
        let id = self.shape_id(shape).ok()?;
        let cleaned = self.exchange::<abi::Clean>(&abi::ShapeId { id }).ok()?;
        cleaned.map(|cleaned| self.shape(cleaned.id))
    }

    fn reversed(&self, shape: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let reversed = self
            .exchange::<abi::Reversed>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(reversed.id))
    }

    fn make_sphere(&self, radius: f64, center: Vector3) -> Result<Shape, GeomError> {
        let request = abi::SphereRequest {
            radius,
            center: [center.x, center.y, center.z],
        };
        let id = self
            .exchange::<abi::MakeSphere>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_cylinder(
        &self,
        radius: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, GeomError> {
        let request = abi::CylinderRequest {
            radius,
            height,
            base: [base.x, base.y, base.z],
            direction: [direction.x, direction.y, direction.z],
        };
        let id = self
            .exchange::<abi::MakeCylinder>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_cone(
        &self,
        radius1: f64,
        radius2: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, GeomError> {
        let request = abi::ConeRequest {
            radius1,
            radius2,
            height,
            base: [base.x, base.y, base.z],
            direction: [direction.x, direction.y, direction.z],
        };
        let id = self.exchange::<abi::MakeCone>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_vertex(&self, point: Vector3) -> Result<Shape, GeomError> {
        let request = abi::VertexRequest {
            point: [point.x, point.y, point.z],
        };
        let id = self
            .exchange::<abi::MakeVertex>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_compound(&self, shapes: &[Shape]) -> Result<Shape, GeomError> {
        let mut members = Vec::with_capacity(shapes.len());
        for shape in shapes {
            members.push(abi::ShapeId {
                id: self.shape_id(shape).map_err(to_geom)?,
            });
        }
        let request = abi::CompoundRequest { shapes: members };
        let id = self
            .exchange::<abi::MakeCompound>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_edge(&self, curve: &EdgeCurve) -> Result<Shape, GeomError> {
        let request = abi::CurveWire::from(curve);
        let id = self.exchange::<abi::MakeEdge>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_wire(&self, edges: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeListRequest {
            shapes: self.shape_ids(edges)?,
        };
        let id = self.exchange::<abi::MakeWire>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_face(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeListRequest {
            shapes: self.shape_ids(wires)?,
        };
        let id = self.exchange::<abi::MakeFace>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_faces(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeListRequest {
            shapes: self.shape_ids(wires)?,
        };
        let id = self.exchange::<abi::MakeFaces>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn add_wire_to_face(&self, face: &Shape, wire: &Shape) -> Result<Shape, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(face).map_err(to_geom)?,
            b: self.shape_id(wire).map_err(to_geom)?,
        };
        let id = self
            .exchange::<abi::AddWireToFace>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_solid(&self, shell: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(shell).map_err(to_geom)?;
        let solid = self
            .exchange::<abi::MakeSolid>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(solid.id))
    }

    fn make_shell(&self, faces: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeListRequest {
            shapes: self.shape_ids(faces)?,
        };
        let id = self.exchange::<abi::MakeShell>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_shell_from_wires(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeListRequest {
            shapes: self.shape_ids(wires)?,
        };
        let id = self
            .exchange::<abi::MakeShellFromWires>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_comp_solid(&self, solids: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeListRequest {
            shapes: self.shape_ids(solids)?,
        };
        let id = self
            .exchange::<abi::MakeCompSolid>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn sew(&self, shape: &Shape, tolerance: f64) -> Result<Shape, GeomError> {
        let request = abi::SewRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            tolerance,
        };
        let id = self.exchange::<abi::Sew>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn connect_edges_to_wires(
        &self,
        shape: &Shape,
        shared: bool,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        let request = abi::ConnectEdgesRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            shared,
            tolerance,
        };
        let id = self
            .exchange::<abi::ConnectEdgesToWires>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_wires(&self, shape: &Shape, op: &str, tolerance: f64) -> Result<Shape, GeomError> {
        let request = abi::MakeWiresRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            op: op.to_string(),
            tolerance,
        };
        let id = self.exchange::<abi::MakeWires>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn transform_geometry(
        &self,
        shape: &Shape,
        matrix: &Matrix4,
        copy: bool,
    ) -> Result<Shape, GeomError> {
        let request = abi::TransformGeometryRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            matrix: matrix.m,
            copy,
        };
        let id = self
            .exchange::<abi::TransformGeometry>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn general_transform(&self, shape: &Shape, matrix: &Matrix4) -> Result<Shape, GeomError> {
        let request = abi::TransformRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            matrix: matrix.m,
        };
        let id = self
            .exchange::<abi::GeneralTransform>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn fix_shape(
        &self,
        shape: &Shape,
        precision: f64,
        min_tolerance: f64,
        max_tolerance: f64,
    ) -> Result<Shape, GeomError> {
        let request = abi::FixShapeRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            precision,
            min_tolerance,
            max_tolerance,
        };
        let id = self.exchange::<abi::FixShape>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn defeature(&self, shape: &Shape, faces: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeAndListRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            others: self.shape_ids(faces)?,
        };
        let id = self.exchange::<abi::Defeature>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_offset(&self, shape: &Shape, distance: f64, join: i32) -> Result<Shape, GeomError> {
        let request = abi::OffsetRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            distance,
            join,
        };
        let id = self
            .exchange::<abi::MakeOffset>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn offset_2d(
        &self,
        shape: &Shape,
        offset: f64,
        join: i32,
        fill: bool,
        open_result: bool,
        intersection: bool,
    ) -> Result<Shape, GeomError> {
        let request = abi::Offset2dRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            offset,
            join,
            fill,
            open_result,
            intersection,
        };
        let id = self.exchange::<abi::Offset2d>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_thickness(
        &self,
        shape: &Shape,
        closing_faces: &[Shape],
        thickness: f64,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        let request = abi::ThicknessRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            closing_faces: self.shape_ids(closing_faces)?,
            thickness,
            tolerance,
        };
        let id = self
            .exchange::<abi::MakeThickness>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn section(&self, a: &Shape, b: &Shape) -> Result<Shape, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(a).map_err(to_geom)?,
            b: self.shape_id(b).map_err(to_geom)?,
        };
        let id = self.exchange::<abi::Section>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn project(&self, shape: &Shape, tools: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeAndListRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            others: self.shape_ids(tools)?,
        };
        let id = self.exchange::<abi::Project>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn project_shape(
        &self,
        target: &Shape,
        tool: &Shape,
        direction: Vector3,
        parallel: bool,
    ) -> Result<Shape, GeomError> {
        let request = abi::ProjectShapeRequest {
            target: self.shape_id(target).map_err(to_geom)?,
            tool: self.shape_id(tool).map_err(to_geom)?,
            direction: [direction.x, direction.y, direction.z],
            parallel,
        };
        let id = self
            .exchange::<abi::ProjectShape>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn complement(&self, shape: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let result = self
            .exchange::<abi::Complement>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(result.id))
    }

    fn remove_internal_wires(
        &self,
        shape: &Shape,
        minimum_area: f64,
    ) -> Result<(Shape, bool), GeomError> {
        let request = abi::RemoveInternalRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            minimum_area,
        };
        let result = self
            .exchange::<abi::RemoveInternalWires>(&request)
            .map_err(to_geom)?;
        Ok((self.shape(result.shape), result.performed))
    }

    fn split_edge(&self, edge: &Shape, parameters: &[f64]) -> Result<Shape, GeomError> {
        let request = abi::SplitEdgeRequest {
            edge: self.shape_id(edge).map_err(to_geom)?,
            parameters: parameters.to_vec(),
        };
        let id = self.exchange::<abi::SplitEdge>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn remove_shape(&self, shape: &Shape, sub: &Shape) -> Result<Shape, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(shape).map_err(to_geom)?,
            b: self.shape_id(sub).map_err(to_geom)?,
        };
        let id = self
            .exchange::<abi::RemoveShape>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn replace_shape(&self, shape: &Shape, from: &Shape, to: &Shape) -> Result<Shape, GeomError> {
        let request = abi::ReplaceRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            from: self.shape_id(from).map_err(to_geom)?,
            to: self.shape_id(to).map_err(to_geom)?,
        };
        let id = self
            .exchange::<abi::ReplaceShape>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn with_orientation(&self, shape: &Shape, orientation: &str) -> Result<Shape, GeomError> {
        let request = abi::OrientationRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            orientation: orientation.to_string(),
        };
        let id = self
            .exchange::<abi::WithOrientation>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn slice(
        &self,
        shape: &Shape,
        direction: Vector3,
        distance: f64,
    ) -> Result<Vec<Shape>, GeomError> {
        let request = abi::SliceRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            direction: [direction.x, direction.y, direction.z],
            distance,
        };
        let ids = self.exchange::<abi::Slice>(&request).map_err(to_geom)?;
        Ok(ids.into_iter().map(|id| self.shape(id.id)).collect())
    }

    fn make_loft(&self, wires: &[Shape], solid: bool) -> Result<Shape, GeomError> {
        let request = abi::LoftRequest {
            wires: self.shape_ids(wires)?,
            solid,
        };
        let id = self.exchange::<abi::MakeLoft>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_ruled_surface(&self, first: &Shape, second: &Shape) -> Result<Shape, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(first).map_err(to_geom)?,
            b: self.shape_id(second).map_err(to_geom)?,
        };
        let id = self
            .exchange::<abi::MakeRuledSurface>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_pipe(
        &self,
        spine: &Shape,
        profile: &Shape,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        let request = abi::PipeRequest {
            spine: self.shape_id(spine).map_err(to_geom)?,
            profile: self.shape_id(profile).map_err(to_geom)?,
            tolerance,
        };
        let id = self.exchange::<abi::MakePipe>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_filled_face(&self, edges: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeListRequest {
            shapes: self.shape_ids(edges)?,
        };
        let id = self
            .exchange::<abi::MakeFilledFace>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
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
    ) -> Result<Shape, GeomError> {
        let request = abi::EvolvedRequest {
            spine: self.shape_id(spine).map_err(to_geom)?,
            profile: self.shape_id(profile).map_err(to_geom)?,
            join,
            axe_profile,
            solid,
            profile_on_spine,
            tolerance,
        };
        let id = self
            .exchange::<abi::MakeEvolved>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn common(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let request = abi::BinaryRequest {
            a: self.shape_id(a).map_err(to_geom)?,
            b: self.shape_id(b).map_err(to_geom)?,
            tolerance,
        };
        let id = self.exchange::<abi::Common>(&request).map_err(to_geom)?;
        Ok(OpResult::new(self.shape(id.id), History::default()))
    }

    fn is_equal(&self, a: &Shape, b: &Shape) -> Result<bool, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(a).map_err(to_geom)?,
            b: self.shape_id(b).map_err(to_geom)?,
        };
        self.exchange::<abi::IsEqual>(&request).map_err(to_geom)
    }

    fn is_valid(&self, shape: &Shape) -> bool {
        let id = match self.shape_id(shape) {
            Ok(id) => id,
            Err(_) => return false,
        };
        self.exchange::<abi::IsValid>(&abi::ShapeId { id })
            .unwrap_or(false)
    }

    /// Same topological entity — the same `TShape` at the same location.
    ///
    /// The arena id is the fast path (two handles leased for one shape id are the
    /// same entity); distinct ids are asked in the guest, which still holds the
    /// OCCT shapes and can run `TopoDS_Shape::IsSame` (`resolve`, `children` and
    /// `elements` all hand back new handles to the same `TShape`).
    fn same_shape(&self, a: &Shape, b: &Shape) -> bool {
        let (a, b) = match (self.shape_id(a), self.shape_id(b)) {
            (Ok(a), Ok(b)) => (a, b),
            _ => return false,
        };
        a == b
            || self
                .exchange::<abi::SameShape>(&abi::EqualRequest { a, b })
                .unwrap_or(false)
    }

    fn refine(&self, shape: &Shape) -> Option<OpResult> {
        let id = self.shape_id(shape).ok()?;
        let refined = self.exchange::<abi::Refine>(&abi::ShapeId { id }).ok()?;
        refined.map(|refined| OpResult::new(self.shape(refined.id), History::default()))
    }

    fn vertex_point(&self, shape: &Shape) -> Option<Vector3> {
        let id = self.shape_id(shape).ok()?;
        let point = self
            .exchange::<abi::VertexPoint>(&abi::ShapeId { id })
            .ok()?;
        point.map(|point| Vector3::new(point.0[0], point.0[1], point.0[2]))
    }

    fn extrude(&self, shape: &Shape, direction: Vector3) -> Result<Shape, GeomError> {
        let request = abi::ExtrudeRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            direction: [direction.x, direction.y, direction.z],
        };
        let id = self.exchange::<abi::Extrude>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn shape_type(&self, shape: &Shape) -> Option<&'static str> {
        let id = self.shape_id(shape).ok()?;
        let name = self.exchange::<abi::ShapeType>(&abi::ShapeId { id }).ok()?;
        name.and_then(|name| static_shape_kind(&name))
    }

    fn orientation(&self, shape: &Shape) -> Option<&'static str> {
        let id = self.shape_id(shape).ok()?;
        let name = self
            .exchange::<abi::Orientation>(&abi::ShapeId { id })
            .ok()?;
        name.and_then(|name| static_orientation(&name))
    }

    fn surface_type(&self, shape: &Shape) -> Option<String> {
        let id = self.shape_id(shape).ok()?;
        self.exchange::<abi::SurfaceType>(&abi::ShapeId { id })
            .ok()?
    }

    fn brep_string(&self, shape: &Shape) -> Result<String, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        self.exchange::<abi::BrepString>(&abi::ShapeId { id })
            .map_err(to_geom)
    }

    fn principal_properties(&self, shape: &Shape) -> Option<PrincipalProperties> {
        let id = self.shape_id(shape).ok()?;
        let props = self
            .exchange::<abi::PrincipalProperties>(&abi::ShapeId { id })
            .ok()?;
        props.map(Into::into)
    }

    fn surface_data(&self, shape: &Shape) -> Option<SurfaceData> {
        let id = self.shape_id(shape).ok()?;
        let data = self
            .exchange::<abi::SurfaceData>(&abi::ShapeId { id })
            .ok()?;
        data.map(Into::into)
    }

    fn planar_normal(&self, shape: &Shape) -> Option<Vector3> {
        let id = self.shape_id(shape).ok()?;
        let normal = self
            .exchange::<abi::PlanarNormal>(&abi::ShapeId { id })
            .ok()?;
        normal.map(|normal| Vector3::new(normal.0[0], normal.0[1], normal.0[2]))
    }

    fn line_direction(&self, edge: &Shape) -> Option<Vector3> {
        let id = self.shape_id(edge).ok()?;
        let direction = self
            .exchange::<abi::LineDirection>(&abi::ShapeId { id })
            .ok()?;
        direction.map(|direction| Vector3::new(direction.0[0], direction.0[1], direction.0[2]))
    }

    fn edge_value_at(&self, edge: &Shape, t: f64) -> Result<Vector3, GeomError> {
        let request = abi::EdgeParameterRequest {
            edge: self.shape_id(edge).map_err(to_geom)?,
            t,
        };
        let point = self
            .exchange::<abi::EdgeValueAt>(&request)
            .map_err(to_geom)?;
        Ok(Vector3::new(point.0[0], point.0[1], point.0[2]))
    }

    fn edge_derivative_at(&self, edge: &Shape, t: f64, order: i32) -> Result<Vector3, GeomError> {
        let request = abi::EdgeDerivativeRequest {
            edge: self.shape_id(edge).map_err(to_geom)?,
            t,
            order,
        };
        let value = self
            .exchange::<abi::EdgeDerivativeAt>(&request)
            .map_err(to_geom)?;
        Ok(Vector3::new(value.0[0], value.0[1], value.0[2]))
    }

    fn edge_curvature_at(&self, edge: &Shape, t: f64) -> Result<f64, GeomError> {
        let request = abi::EdgeParameterRequest {
            edge: self.shape_id(edge).map_err(to_geom)?,
            t,
        };
        self.exchange::<abi::EdgeCurvatureAt>(&request)
            .map_err(to_geom)
    }

    fn edge_center_of_curvature_at(&self, edge: &Shape, t: f64) -> Result<Vector3, GeomError> {
        let request = abi::EdgeParameterRequest {
            edge: self.shape_id(edge).map_err(to_geom)?,
            t,
        };
        let point = self
            .exchange::<abi::EdgeCenterOfCurvatureAt>(&request)
            .map_err(to_geom)?;
        Ok(Vector3::new(point.0[0], point.0[1], point.0[2]))
    }

    fn edge_parameter_by_length(
        &self,
        edge: &Shape,
        length: f64,
        tolerance: f64,
    ) -> Result<f64, GeomError> {
        let request = abi::EdgeByLengthRequest {
            edge: self.shape_id(edge).map_err(to_geom)?,
            length,
            tolerance,
        };
        self.exchange::<abi::EdgeParameterByLength>(&request)
            .map_err(to_geom)
    }

    fn edge_discretize(
        &self,
        edge: &Shape,
        mode: i32,
        value: f64,
        curvature: f64,
        minimum: i32,
        first: f64,
        last: f64,
    ) -> Result<Vec<Vector3>, GeomError> {
        let request = abi::EdgeDiscretizeRequest {
            edge: self.shape_id(edge).map_err(to_geom)?,
            mode,
            value,
            curvature,
            minimum,
            first,
            last,
        };
        let points = self
            .exchange::<abi::EdgeDiscretize>(&request)
            .map_err(to_geom)?;
        Ok(points
            .into_iter()
            .map(|point| Vector3::new(point.0[0], point.0[1], point.0[2]))
            .collect())
    }

    fn edge_first_vertex(&self, edge: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(edge).map_err(to_geom)?;
        let vertex = self
            .exchange::<abi::EdgeFirstVertex>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(vertex.id))
    }

    fn edge_last_vertex(&self, edge: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(edge).map_err(to_geom)?;
        let vertex = self
            .exchange::<abi::EdgeLastVertex>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(vertex.id))
    }

    fn face_value_at(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let request = abi::SurfaceParameterRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            u,
            v,
        };
        let point = self
            .exchange::<abi::FaceValueAt>(&request)
            .map_err(to_geom)?;
        Ok(Vector3::new(point.0[0], point.0[1], point.0[2]))
    }

    fn face_normal_at(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let request = abi::SurfaceParameterRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            u,
            v,
        };
        let normal = self
            .exchange::<abi::FaceNormalAt>(&request)
            .map_err(to_geom)?;
        Ok(Vector3::new(normal.0[0], normal.0[1], normal.0[2]))
    }

    fn face_curvature_at(&self, face: &Shape, u: f64, v: f64) -> Result<(f64, f64), GeomError> {
        let request = abi::SurfaceParameterRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            u,
            v,
        };
        let curvature = self
            .exchange::<abi::FaceCurvatureAt>(&request)
            .map_err(to_geom)?;
        Ok((curvature.first, curvature.second))
    }

    fn face_derivative_at(
        &self,
        face: &Shape,
        u: f64,
        v: f64,
        order: i32,
    ) -> Result<(Vector3, Vector3), GeomError> {
        let request = abi::FaceDerivativeRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            u,
            v,
            order,
        };
        let derivatives = self
            .exchange::<abi::FaceDerivativeAt>(&request)
            .map_err(to_geom)?;
        Ok((
            Vector3::new(derivatives.du[0], derivatives.du[1], derivatives.du[2]),
            Vector3::new(derivatives.dv[0], derivatives.dv[1], derivatives.dv[2]),
        ))
    }

    fn face_uv_nodes(&self, face: &Shape) -> Result<Vec<(f64, f64)>, GeomError> {
        let id = self.shape_id(face).map_err(to_geom)?;
        let nodes = self
            .exchange::<abi::FaceUvNodes>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(nodes.into_iter().map(|node| (node.u, node.v)).collect())
    }

    fn surface_normal(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let request = abi::SurfaceParameterRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            u,
            v,
        };
        let normal = self
            .exchange::<abi::SurfaceNormal>(&request)
            .map_err(to_geom)?;
        Ok(Vector3::new(normal.0[0], normal.0[1], normal.0[2]))
    }

    fn surface_parameter(&self, face: &Shape, point: Vector3) -> Result<(f64, f64), GeomError> {
        let request = abi::SurfacePointRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            point: [point.x, point.y, point.z],
        };
        let uv = self
            .exchange::<abi::SurfaceParameter>(&request)
            .map_err(to_geom)?;
        Ok((uv.u, uv.v))
    }

    fn surface_bounds(&self, face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        let id = self.shape_id(face).map_err(to_geom)?;
        let bounds = self
            .exchange::<abi::SurfaceBounds>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok((bounds.u0, bounds.u1, bounds.v0, bounds.v1))
    }

    fn surface_curvature(&self, face: &Shape, u: f64, v: f64) -> Result<(f64, f64), GeomError> {
        let request = abi::SurfaceParameterRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            u,
            v,
        };
        let curvature = self
            .exchange::<abi::SurfaceCurvature>(&request)
            .map_err(to_geom)?;
        Ok((curvature.first, curvature.second))
    }

    fn surface_periodicity(&self, face: &Shape) -> Result<(bool, bool, f64, f64), GeomError> {
        let id = self.shape_id(face).map_err(to_geom)?;
        let periodicity = self
            .exchange::<abi::SurfacePeriodicity>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok((
            periodicity.u_periodic,
            periodicity.v_periodic,
            periodicity.u_period,
            periodicity.v_period,
        ))
    }

    fn face_is_part_of_domain(&self, face: &Shape, u: f64, v: f64) -> Result<bool, GeomError> {
        let request = abi::SurfaceParameterRequest {
            face: self.shape_id(face).map_err(to_geom)?,
            u,
            v,
        };
        self.exchange::<abi::FaceIsPartOfDomain>(&request)
            .map_err(to_geom)
    }

    fn curve_of(&self, shape: &Shape) -> Result<EdgeCurve, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let wire = self
            .exchange::<abi::CurveOf>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        EdgeCurve::try_from(wire).map_err(|error| -> GeomError { Box::new(error) })
    }

    fn save_shape(&self, shape: &Shape) -> Vec<u8> {
        let Ok(id) = self.shape_id(shape) else {
            return Vec::new();
        };
        match self.exchange::<abi::SaveShape>(&abi::ShapeId { id }) {
            Ok(bytes) => bytes.0,
            Err(_) => Vec::new(),
        }
    }

    fn from_brep_string(&self, brep: &str) -> Result<Shape, GeomError> {
        let id = self
            .exchange::<abi::FromBrepString>(&brep.to_string())
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn dump_string(&self, shape: &Shape) -> Result<String, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        self.exchange::<abi::DumpString>(&abi::ShapeId { id })
            .map_err(to_geom)
    }

    fn brep_binary(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let bytes = self
            .exchange::<abi::BrepBinary>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(bytes.0)
    }

    fn from_brep_binary(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        let request = abi::RawBytes(bytes.to_vec());
        let id = self
            .exchange::<abi::FromBrepBinary>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn iges_bytes(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let bytes = self
            .exchange::<abi::IgesBytes>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(bytes.0)
    }

    fn from_iges_bytes(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        let request = abi::RawBytes(bytes.to_vec());
        let id = self
            .exchange::<abi::FromIgesBytes>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn stl_bytes(&self, shape: &Shape, deflection: f64) -> Result<Vec<u8>, GeomError> {
        let request = abi::ShapeDeflectionRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            deflection,
        };
        let bytes = self.exchange::<abi::StlBytes>(&request).map_err(to_geom)?;
        Ok(bytes.0)
    }

    fn dist_to_shape(&self, first: &Shape, second: &Shape) -> Result<ShapeDistance, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(first).map_err(to_geom)?,
            b: self.shape_id(second).map_err(to_geom)?,
        };
        let distance = self
            .exchange::<abi::DistToShape>(&request)
            .map_err(to_geom)?;
        Ok(ShapeDistance {
            distance: distance.distance,
            first: Vector3::new(distance.first[0], distance.first[1], distance.first[2]),
            second: Vector3::new(distance.second[0], distance.second[1], distance.second[2]),
        })
    }

    fn global_tolerance(&self, shape: &Shape, mode: i32) -> Result<f64, GeomError> {
        let request = abi::GlobalToleranceRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            mode,
        };
        self.exchange::<abi::GlobalTolerance>(&request)
            .map_err(to_geom)
    }

    fn limit_tolerance(
        &self,
        shape: &Shape,
        minimum: f64,
        maximum: f64,
        kind: ToleranceKind,
    ) -> Result<bool, GeomError> {
        let request = abi::ToleranceWindowRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            minimum,
            maximum,
            kind: kind.into(),
        };
        self.exchange::<abi::LimitTolerance>(&request)
            .map_err(to_geom)
    }

    fn tolerance_in(
        &self,
        shape: &Shape,
        minimum: f64,
        maximum: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        let request = abi::ToleranceWindowRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            minimum,
            maximum,
            kind: kind.into(),
        };
        let ids = self
            .exchange::<abi::ToleranceIn>(&request)
            .map_err(to_geom)?;
        Ok(ids.into_iter().map(|id| self.shape(id.id)).collect())
    }

    fn tolerance_over(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        let request = abi::ToleranceOverRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            value,
            kind: kind.into(),
        };
        let ids = self
            .exchange::<abi::ToleranceOver>(&request)
            .map_err(to_geom)?;
        Ok(ids.into_iter().map(|id| self.shape(id.id)).collect())
    }

    fn fix_tolerance(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<(), GeomError> {
        let request = abi::FixToleranceRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            value,
            kind: kind.into(),
        };
        let _: abi::Empty = self
            .exchange::<abi::FixTolerance>(&request)
            .map_err(to_geom)?;
        Ok(())
    }

    fn shell_free_edges(&self, shell: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(shell).map_err(to_geom)?;
        let free = self
            .exchange::<abi::ShellFreeEdges>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(free.id))
    }

    fn is_inside(
        &self,
        shape: &Shape,
        point: Vector3,
        tolerance: f64,
        check_face: bool,
    ) -> Result<bool, GeomError> {
        let request = abi::IsInsideRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            point: [point.x, point.y, point.z],
            tolerance,
            check_face,
        };
        self.exchange::<abi::IsInside>(&request).map_err(to_geom)
    }

    fn is_partner(&self, a: &Shape, b: &Shape) -> Result<bool, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(a).map_err(to_geom)?,
            b: self.shape_id(b).map_err(to_geom)?,
        };
        self.exchange::<abi::IsPartner>(&request).map_err(to_geom)
    }

    fn make_bspline_edge(&self, points: &[Vector3], periodic: bool) -> Result<Shape, GeomError> {
        let request = abi::PointsRequest {
            points: points
                .iter()
                .map(|point| [point.x, point.y, point.z])
                .collect(),
            periodic,
        };
        let id = self
            .exchange::<abi::MakeBsplineEdge>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_bspline_poles(
        &self,
        poles: &[Vector3],
        degree: i32,
        periodic: bool,
    ) -> Result<Shape, GeomError> {
        let request = abi::PolesRequest {
            poles: poles.iter().map(|pole| [pole.x, pole.y, pole.z]).collect(),
            degree,
            periodic,
        };
        let id = self
            .exchange::<abi::MakeBsplinePoles>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn to_nurbs(&self, shape: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let converted = self
            .exchange::<abi::ToNurbs>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(converted.id))
    }

    fn bspline_surface_interpolate(
        &self,
        rows: &[Vec<Vector3>],
    ) -> Result<BsplineSurfaceData, GeomError> {
        let request = abi::GridRequest {
            rows: Self::grid(rows),
        };
        let data = self
            .exchange::<abi::BsplineSurfaceInterpolate>(&request)
            .map_err(to_geom)?;
        Ok(data.into())
    }

    fn bspline_surface_face(&self, rows: &[Vec<Vector3>]) -> Result<Shape, GeomError> {
        let request = abi::GridRequest {
            rows: Self::grid(rows),
        };
        let id = self
            .exchange::<abi::BsplineSurfaceFace>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn face_curve_on_surface(
        &self,
        face: &Shape,
        edge: &Shape,
    ) -> Result<Option<Bspline2dData>, GeomError> {
        let request = abi::EqualRequest {
            a: self.shape_id(face).map_err(to_geom)?,
            b: self.shape_id(edge).map_err(to_geom)?,
        };
        let data = self
            .exchange::<abi::FaceCurveOnSurface>(&request)
            .map_err(to_geom)?;
        Ok(data.map(Into::into))
    }

    fn face_validate(&self, face: &Shape) -> Result<Shape, GeomError> {
        let id = self.shape_id(face).map_err(to_geom)?;
        let validated = self
            .exchange::<abi::FaceValidate>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(self.shape(validated.id))
    }

    fn bspline_edit(
        &self,
        curve: &NurbsCurve,
        edit: &BsplineEdit,
    ) -> Result<NurbsCurve, GeomError> {
        let request = abi::BsplineEditRequest {
            curve: abi::NurbsCurveWire::from(curve),
            edit: abi::BsplineEditWire::from(edit),
        };
        let edited = self
            .exchange::<abi::BsplineEdit>(&request)
            .map_err(to_geom)?;
        NurbsCurve::try_from(edited).map_err(|error| -> GeomError { Box::new(error) })
    }

    fn revolve(
        &self,
        shape: &Shape,
        center: Vector3,
        axis: Vector3,
        angle: f64,
    ) -> Result<Shape, GeomError> {
        let request = abi::RevolveRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            center: [center.x, center.y, center.z],
            axis: [axis.x, axis.y, axis.z],
            angle,
        };
        let id = self.exchange::<abi::Revolve>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn chamfer(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        d1: f64,
        d2: Option<f64>,
    ) -> Result<OpResult, GeomError> {
        let request = abi::ChamferRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            edges: edges.iter().map(|edge| edge.name.clone()).collect(),
            d1,
            d2,
        };
        let id = self.exchange::<abi::Chamfer>(&request).map_err(to_geom)?;
        Ok(OpResult::new(self.shape(id.id), History::default()))
    }

    fn remove_shapes(&self, shape: &Shape, shapes: &[Shape]) -> Result<Shape, GeomError> {
        let request = abi::ShapeAndListRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            others: self.shape_ids(shapes)?,
        };
        let id = self
            .exchange::<abi::RemoveShapes>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn replace_shapes(
        &self,
        shape: &Shape,
        replacements: &[(Shape, Shape)],
    ) -> Result<Shape, GeomError> {
        let mut from = Vec::with_capacity(replacements.len());
        let mut to = Vec::with_capacity(replacements.len());
        for (old, new) in replacements {
            from.push(self.shape_id(old).map_err(to_geom)?);
            to.push(self.shape_id(new).map_err(to_geom)?);
        }
        let request = abi::ReplaceManyRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            from,
            to,
        };
        let id = self
            .exchange::<abi::ReplaceShapes>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn sub_shapes_of_type(&self, shape: &Shape, kind: &str) -> Vec<Shape> {
        let Ok(id) = self.shape_id(shape) else {
            return Vec::new();
        };
        let request = abi::KindRequest {
            shape: id,
            kind: kind.to_string(),
        };
        let Ok(ids) = self.exchange::<abi::SubShapesOfType>(&request) else {
            return Vec::new();
        };
        ids.into_iter().map(|id| self.shape(id.id)).collect()
    }

    fn child_shapes_of_type(
        &self,
        shape: &Shape,
        kind: &str,
        avoid: Option<&str>,
    ) -> Result<Vec<Shape>, GeomError> {
        let request = abi::ChildKindRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            kind: kind.to_string(),
            avoid: avoid.map(str::to_string),
        };
        let ids = self
            .exchange::<abi::ChildShapesOfType>(&request)
            .map_err(to_geom)?;
        Ok(ids.into_iter().map(|id| self.shape(id.id)).collect())
    }

    fn general_fuse(
        &self,
        shapes: &[Shape],
        tolerance: f64,
    ) -> Result<(Shape, Vec<Vec<Shape>>), GeomError> {
        let request = abi::GeneralFuseRequest {
            shapes: self.shape_ids(shapes)?,
            tolerance,
        };
        let result = self
            .exchange::<abi::GeneralFuse>(&request)
            .map_err(to_geom)?;
        let pieces = result
            .pieces
            .into_iter()
            .map(|group| group.into_iter().map(|id| self.shape(id)).collect())
            .collect();
        Ok((self.shape(result.shape), pieces))
    }

    fn split_shape(
        &self,
        shape: &Shape,
        tools: &[(Shape, Shape)],
        check_interior: bool,
    ) -> Result<(Vec<Shape>, Vec<Shape>), GeomError> {
        let mut pairs = Vec::with_capacity(tools.len());
        for (tool, face) in tools {
            pairs.push([
                self.shape_id(tool).map_err(to_geom)?,
                self.shape_id(face).map_err(to_geom)?,
            ]);
        }
        let request = abi::SplitShapeRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            tools: pairs,
            check_interior,
        };
        let result = self
            .exchange::<abi::SplitShape>(&request)
            .map_err(to_geom)?;
        Ok((
            result.direct.into_iter().map(|id| self.shape(id)).collect(),
            result.left.into_iter().map(|id| self.shape(id)).collect(),
        ))
    }

    fn make_shape_from_mesh(
        &self,
        points: &[Vector3],
        facets: &[[usize; 3]],
        tolerance: f64,
        sew: bool,
    ) -> Result<Shape, GeomError> {
        let request = abi::MeshRequest {
            points: points
                .iter()
                .map(|point| [point.x, point.y, point.z])
                .collect(),
            facets: facets
                .iter()
                .map(|facet| [facet[0] as u32, facet[1] as u32, facet[2] as u32])
                .collect(),
            tolerance,
            sew,
        };
        let id = self
            .exchange::<abi::MakeShapeFromMesh>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn ancestors(&self, shape: &Shape, element: &ElementRef, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(id) = self.shape_id(shape) else {
            return Vec::new();
        };
        let request = abi::AncestorsRequest {
            shape: id,
            element: element.name.clone(),
            kind: abi::ElementKindWire(Self::kind_code(kind)),
        };
        let Ok(wires) = self.exchange::<abi::Ancestors>(&request) else {
            return Vec::new();
        };
        wires
            .into_iter()
            .map(|wire| ElementRef {
                shape: self.shape(wire.shape),
                name: wire.name,
            })
            .collect()
    }

    fn continuity(&self, shape: &Shape, a: &ElementRef, b: &ElementRef) -> Option<Continuity> {
        let shape_id = self.shape_id(shape).ok()?;
        let a_id = self.shape_id(&a.shape).ok()?;
        let b_id = self.shape_id(&b.shape).ok()?;
        let request = abi::ContinuityRequest {
            shape: shape_id,
            a: a_id,
            b: b_id,
        };
        let wire = self.exchange::<abi::Continuity>(&request).ok()?;
        wire.map(Continuity::from)
    }

    #[allow(clippy::too_many_arguments)]
    fn reflect_lines(
        &self,
        shape: &Shape,
        view: Vector3,
        position: Vector3,
        up: Vector3,
        edge_type: &str,
        visible: bool,
        on_shape: bool,
    ) -> Result<Shape, GeomError> {
        let request = abi::ReflectLinesRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            view: [view.x, view.y, view.z],
            position: [position.x, position.y, position.z],
            up: [up.x, up.y, up.z],
            edge_type: edge_type.to_string(),
            visible,
            on_shape,
        };
        let id = self
            .exchange::<abi::ReflectLines>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_helix(
        &self,
        pitch: f64,
        height: f64,
        radius: f64,
        angle: f64,
        left: bool,
    ) -> Result<Shape, GeomError> {
        let request = abi::HelixRequest {
            pitch,
            height,
            radius,
            angle,
            left,
        };
        let id = self.exchange::<abi::MakeHelix>(&request).map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_thread(
        &self,
        pitch: f64,
        depth: f64,
        height: f64,
        radius: f64,
    ) -> Result<Shape, GeomError> {
        let request = abi::ThreadRequest {
            pitch,
            depth,
            height,
            radius,
        };
        let id = self
            .exchange::<abi::MakeThread>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn fillet_variable(
        &self,
        shape: &Shape,
        edges: &[Shape],
        start_radii: &[f64],
        end_radii: &[f64],
    ) -> Result<Shape, GeomError> {
        let request = abi::FilletVariableRequest {
            shape: self.shape_id(shape).map_err(to_geom)?,
            edges: self.shape_ids(edges)?,
            start_radii: start_radii.to_vec(),
            end_radii: end_radii.to_vec(),
        };
        let id = self
            .exchange::<abi::FilletVariable>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_face_on_surface(
        &self,
        surface: &SurfaceSpec,
        wires: &[Shape],
    ) -> Result<Shape, GeomError> {
        let request = abi::FaceOnSurfaceRequest {
            surface: abi::SurfaceSpecWire::from(surface),
            wires: self.shape_ids(wires)?,
        };
        let id = self
            .exchange::<abi::MakeFaceOnSurface>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn make_face_on_band(
        &self,
        surface: &SurfaceSpec,
        u1: f64,
        u2: f64,
        v1: f64,
        v2: f64,
    ) -> Result<Shape, GeomError> {
        let request = abi::FaceOnBandRequest {
            surface: abi::SurfaceSpecWire::from(surface),
            u1,
            u2,
            v1,
            v2,
        };
        let id = self
            .exchange::<abi::MakeFaceOnBand>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    /// Classify a failed call for the UI.
    ///
    /// The classifier is host-local: the error is already here, and the guest
    /// cannot know how a transport failure maps to a user-visible verdict. An
    /// unsupported op or a shape from another arena is the caller's mistake; a
    /// trap, a protocol error or a guest kernel error is a kernel anomaly. A
    /// typed guest error keeps the operation the guest reported, so a refusal
    /// like `fillet` still reads as a `fillet` refusal here.
    fn classify(&self, error: &GeomError) -> FailureKind {
        classify_host_error(error)
    }

    fn kernel_name(&self) -> &'static str {
        "OCCT (wasm)"
    }

    fn load_shape(&self, bytes: &[u8]) -> Option<Shape> {
        let request = abi::RawBytes(bytes.to_vec());
        let id = self.exchange::<abi::LoadShape>(&request).ok()?;
        Some(self.shape(id.id))
    }

    fn step_bytes(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        let id = self.shape_id(shape).map_err(to_geom)?;
        let bytes = self
            .exchange::<abi::StepBytes>(&abi::ShapeId { id })
            .map_err(to_geom)?;
        Ok(bytes.0)
    }

    fn from_step_bytes(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        let request = abi::RawBytes(bytes.to_vec());
        let id = self
            .exchange::<abi::FromStepBytes>(&request)
            .map_err(to_geom)?;
        Ok(self.shape(id.id))
    }

    fn elements(&self, shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(id) = self.shape_id(shape) else {
            return Vec::new();
        };
        let request = abi::ElementsRequest {
            shape: id,
            kind: kind_code(kind),
        };
        let Ok(elements) = self.exchange::<abi::Elements>(&request) else {
            return Vec::new();
        };
        elements
            .into_iter()
            .map(|element| ElementRef {
                shape: self.shape(element.shape),
                name: element.name,
            })
            .collect()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::BOOLEANS
            .union(Capabilities::FILLET)
            .union(Capabilities::TESSELLATION)
            .union(Capabilities::TOPOLOGY)
    }
}

fn engine() -> HostResult<wasmtime::Engine> {
    let mut config = wasmtime::Config::new();
    config.wasm_simd(true);
    // The kernel is native `exnref`; without this the module does not parse.
    config.wasm_exceptions(true);
    config.epoch_interruption(true);
    // Wasmtime 51 replaced `cache_config_load_default()` with `Cache::from_file`.
    // `None` reads the system default config, or uses the defaults if it is absent.
    match wasmtime::Cache::from_file(None) {
        Ok(cache) => {
            config.cache(Some(cache));
        }
        Err(error) => eprintln!("wasmtime AOT cache disabled: {error}"),
    }
    wasmtime::Engine::new(&config).map_err(|error| HostError::Worker(error.to_string()))
}

fn worker_loop(
    engine: Arc<wasmtime::Engine>,
    module: Arc<wasmtime::Module>,
    receiver: mpsc::Receiver<Command>,
    ready: mpsc::SyncSender<HostResult<()>>,
) {
    let mut host = match WasmtimeHost::instantiate(&engine, &module) {
        Ok(host) => {
            let _ = ready.send(Ok(()));
            host
        }
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    while let Ok(command) = receiver.recv() {
        match command {
            Command::Invoke { op, request, reply } => {
                let result = call_host(&mut host, op, &request);
                let dead = matches!(&result, Err(error) if is_fatal(error));
                let _ = reply.send(result);
                if dead {
                    // A trap, panic or closed store leaves the instance
                    // unusable. Exit so `OcctWasmBackend::call` retires this
                    // worker and the next call spawns a fresh instance.
                    break;
                }
            }
            Command::DropShape(id) => {
                match exchange_host::<abi::DropShape>(&mut host, &abi::ShapeId { id }) {
                    Ok(_) => {}
                    // A trap means the instance is already gone: `Drop`
                    // advances the epoch to cancel an in-flight call, so a drop
                    // that happens to be executing is cancelled with it. The
                    // arena dies with the instance and the drop was
                    // best-effort, so this is ordinary teardown, not a failure.
                    // The next call sees the closed channel, retires this
                    // worker and starts a fresh one.
                    Err(error) if is_fatal(&error) => break,
                    Err(error) => {
                        // A non-fatal error (wire, protocol) is real: `Drop`
                        // cannot report it, so surface it instead of leaking.
                        eprintln!("kernel DropShape({id}) failed: {error}");
                    }
                }
            }
            Command::Shutdown => break,
        }
    }
}

/// Run one host call, converting a panic into a `HostError` so a kernel bug can
/// never unwind into (and terminate) FerroCAD.
fn call_host(host: &mut WasmtimeHost, op: u32, request: &[u8]) -> HostResult<Vec<u8>> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host.call(op, request))) {
        Ok(result) => result,
        Err(payload) => Err(HostError::Panic(panic_message(payload))),
    }
}

/// Typed [`call_host`]: encode `O::Request`, send `O::ID`, decode `O::Response`.
///
/// The worker's internal `DropShape` path uses this so it can never send
/// hand-built bytes.
fn exchange_host<O: abi::KernelOp>(
    host: &mut WasmtimeHost,
    request: &O::Request,
) -> HostResult<O::Response> {
    let response = call_host(host, O::ID, &request.encode())?;
    O::Response::decode(&response).map_err(protocol)
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_string()
    }
}

fn protocol(error: abi::WireError) -> HostError {
    HostError::Protocol(error.0)
}

/// Whether an error leaves the kernel instance unusable, so the worker must be
/// retired and the next call must start a fresh instance.
fn is_fatal(error: &HostError) -> bool {
    matches!(
        error,
        HostError::Trap(_) | HostError::Panic(_) | HostError::Closed
    )
}

/// Classify a host error into the kernel-neutral verdict the UI shows.
fn classify_host_error(error: &GeomError) -> FailureKind {
    if error.downcast_ref::<UnsupportedOperation>().is_some() {
        return FailureKind::Invalid {
            reason: InvalidReason::Other(error.to_string()),
            message: error.to_string(),
        };
    }
    match error.downcast_ref::<HostError>() {
        Some(HostError::GuestInvalid { what, message }) => FailureKind::Invalid {
            reason: InvalidReason::Other(what.clone()),
            message: message.clone(),
        },
        Some(HostError::GuestKernel {
            operation, message, ..
        }) => FailureKind::Kernel {
            operation: intern_operation(operation),
            message: message.clone(),
        },
        Some(HostError::Unsupported(name)) => FailureKind::Invalid {
            reason: InvalidReason::Other((*name).to_string()),
            message: error.to_string(),
        },
        Some(HostError::WrongBackend) | Some(HostError::StaleShape) => FailureKind::Invalid {
            reason: InvalidReason::NullShape,
            message: error.to_string(),
        },
        Some(host) => FailureKind::Kernel {
            operation: "wasm",
            message: host.to_string(),
        },
        None => FailureKind::Kernel {
            operation: "wasm",
            message: error.to_string(),
        },
    }
}

/// Intern the operation names a guest refusal can carry.
///
/// `FailureKind::Kernel::operation` is `&'static str`; the wire carries a
/// `String`. Only the dress-up and builder operations the conformance suite
/// treats as refusals are listed; anything else keeps the doorway tag, which
/// is what the host reported before typed errors.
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

/// Map a host failure to a [`GeomError`], preserving the "unsupported" kind so a
/// missing op reads like the trait's own `unsupported(..)`.
fn to_geom(error: HostError) -> GeomError {
    match error {
        HostError::Unsupported(name) => ferrocad_geom::unsupported(name),
        other => Box::new(other),
    }
}

fn kind_code(kind: ElementKind) -> u8 {
    match kind {
        ElementKind::Solid => 0,
        ElementKind::Shell => 1,
        ElementKind::Face => 2,
        ElementKind::Wire => 3,
        ElementKind::Edge => 4,
        ElementKind::Vertex => 5,
    }
}

fn kind_from_code(code: u8) -> Option<ElementKind> {
    match code {
        0 => Some(ElementKind::Solid),
        1 => Some(ElementKind::Shell),
        2 => Some(ElementKind::Face),
        3 => Some(ElementKind::Wire),
        4 => Some(ElementKind::Edge),
        5 => Some(ElementKind::Vertex),
        _ => None,
    }
}

/// Map a wire shape-kind name to a `'static` literal.
///
/// The kernel only ever emits these names (`shape_kind` in `ferrocad_occt`), so
/// a bounded table keeps the `Option<&'static str>` signature without leaking
/// or unbounded interning; anything unexpected degrades to `None`.
fn static_shape_kind(name: &str) -> Option<&'static str> {
    match name {
        "Compound" => Some("Compound"),
        "CompSolid" => Some("CompSolid"),
        "Solid" => Some("Solid"),
        "Shell" => Some("Shell"),
        "Face" => Some("Face"),
        "Wire" => Some("Wire"),
        "Edge" => Some("Edge"),
        "Vertex" => Some("Vertex"),
        "Shape" => Some("Shape"),
        _ => None,
    }
}

/// Map a wire orientation name to a `'static` literal (same rationale).
fn static_orientation(name: &str) -> Option<&'static str> {
    match name {
        "Forward" => Some("Forward"),
        "Reversed" => Some("Reversed"),
        "Internal" => Some("Internal"),
        "External" => Some("External"),
        _ => None,
    }
}

/// One shape id in the guest arena, reference-counted by [`WasmShape`] clones.
struct ShapeLease {
    id: u32,
    /// `None` once the lease is detached (the instance retired). A detached
    /// lease never enqueues `DropShape`, because its id belongs to an arena that
    /// no longer exists — and a fresh instance may reuse that id.
    commands: Option<mpsc::Sender<Command>>,
}

impl Drop for ShapeLease {
    fn drop(&mut self) {
        // Fire-and-forget: the worker may already be gone at shutdown.
        if let Some(commands) = &self.commands {
            let _ = commands.send(Command::DropShape(self.id));
        }
    }
}

#[derive(Clone)]
struct WasmShape {
    lease: Arc<ShapeLease>,
    generation: u64,
    /// The backend instance this shape was leased from (see
    /// [`OcctWasmBackend::token`]).
    token: Arc<()>,
}

impl WasmShape {
    fn new(
        id: u32,
        commands: Option<&mpsc::Sender<Command>>,
        generation: u64,
        token: Arc<()>,
    ) -> Self {
        Self {
            lease: Arc::new(ShapeLease {
                id,
                commands: commands.cloned(),
            }),
            generation,
            token,
        }
    }

    fn token(&self) -> &Arc<()> {
        &self.token
    }

    fn id(&self) -> u32 {
        self.lease.id
    }

    fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny freestanding module: `invoke` echoes the request with a status
    /// byte, so the transport can be tested without OCCT.
    fn echo() -> Vec<u8> {
        wat::parse_str(format!(
            r#"
        (module
          (memory (export "memory") 1)
          (func (export "abi_version") (result i32) (i32.const {abi_version}))
          (func (export "alloc") (param $len i32) (result i32)
            (i32.const 1024))
          (func (export "dealloc") (param i32 i32))
          (func (export "invoke") (param $op i32) (param $ptr i32) (param $len i32) (result i64)
            (i32.store8 (i32.const 2048) (i32.const 0))
            (memory.copy (i32.const 2049) (local.get $ptr) (local.get $len))
            (i64.or
              (i64.shl (i64.const 2048) (i64.const 32))
              (i64.extend_i32_u (i32.add (local.get $len) (i32.const 1))))))
        "#,
            abi_version = abi::ABI_VERSION
        ))
        .unwrap()
    }

    #[test]
    fn echoes_a_request_through_the_worker() {
        let backend = OcctWasmBackend::from_bytes(&echo()).unwrap();
        let response = backend.call_raw(abi::Op::Ping.code(), b"hello").unwrap();
        assert_eq!(response, b"hello");
    }

    /// Two backends both start at generation 1. The per-backend token is what
    /// refuses a shape from the other one; the echo module keeps this fast (the
    /// real kernel's Cranelift compile is minutes, not the point of the check).
    #[test]
    fn a_shape_from_another_backend_is_refused() {
        let first = OcctWasmBackend::from_bytes(&echo()).expect("first backend");
        let second = OcctWasmBackend::from_bytes(&echo()).expect("second backend");
        let shape = first.shape(1);
        assert_eq!(first.shape_id(&shape).expect("its own shape"), 1);
        assert!(
            matches!(second.shape_id(&shape), Err(HostError::WrongBackend)),
            "a shape from another backend must not be accepted"
        );
    }

    fn manifest_for(wasm: &[u8]) -> ferrocad_occt_artifacts::KernelManifest {
        use ferrocad_occt_artifacts::{
            KERNEL_KIND, KERNEL_TARGET, KernelArtifact, KernelManifest, MANIFEST_SCHEMA,
            OcctDistPin, sha256_hex,
        };
        KernelManifest {
            schema: MANIFEST_SCHEMA,
            kind: KERNEL_KIND.to_string(),
            abi_version: u32::from(abi::ABI_VERSION),
            occt_version: "8.0.2".to_string(),
            target: KERNEL_TARGET.to_string(),
            wasm_eh: "exnref".to_string(),
            simd128: true,
            occt_dist: OcctDistPin {
                release: "v8.0.2-r2".to_string(),
                manifest_sha256: "00".repeat(32),
            },
            artifacts: vec![KernelArtifact {
                name: "ferrocad_occt_wasm.wasm".to_string(),
                sha256: sha256_hex(wasm),
                size: wasm.len() as u64,
            }],
        }
    }

    #[test]
    fn verifies_the_artifact_before_loading() {
        let wasm = echo();
        let manifest = manifest_for(&wasm);
        let backend = OcctWasmBackend::from_verified(&manifest, &wasm).unwrap();
        assert_eq!(
            backend.call_raw(abi::Op::Ping.code(), b"hi").unwrap(),
            b"hi"
        );

        let mut tampered = wasm.clone();
        tampered.push(0);
        assert!(OcctWasmBackend::from_verified(&manifest, &tampered).is_err());
    }

    #[test]
    fn formats_a_panic_message() {
        let payload = std::panic::catch_unwind(|| panic!("boom")).unwrap_err();
        assert_eq!(panic_message(payload), "boom");
        let payload = std::panic::catch_unwind(|| std::panic::panic_any(42u32)).unwrap_err();
        assert_eq!(panic_message(payload), "unknown panic");
    }

    #[test]
    fn drops_a_shape_handle_without_blocking() {
        let backend = OcctWasmBackend::from_bytes(&echo()).unwrap();
        let shape = backend.shape(7);
        drop(shape);
        // A later call still works, proving the drop enqueued rather than deadlocked.
        assert_eq!(backend.call_raw(abi::Op::Ping.code(), b"x").unwrap(), b"x");
    }

    /// `invoke` never returns, so only epoch interruption can stop it.
    fn spin() -> Vec<u8> {
        wat::parse_str(format!(
            r#"
        (module
          (memory (export "memory") 1)
          (func (export "abi_version") (result i32) (i32.const {abi_version}))
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "dealloc") (param i32 i32))
          (func (export "invoke") (param i32 i32 i32) (result i64)
            (loop $spin (br $spin))
            (i64.const 0)))
        "#,
            abi_version = abi::ABI_VERSION
        ))
        .unwrap()
    }

    #[test]
    fn cancel_interrupts_a_hung_call() {
        let backend = Arc::new(OcctWasmBackend::from_bytes(&spin()).unwrap());
        let worker = Arc::clone(&backend);
        let handle = std::thread::spawn(move || worker.call_raw(abi::Op::Ping.code(), b""));
        std::thread::sleep(std::time::Duration::from_millis(50));
        backend.cancel();
        let result = handle.join().unwrap();
        assert!(matches!(result, Err(HostError::Trap(_))), "{result:?}");
    }

    /// Spins only for the `Tessellate` op, echoing every other request. Used to
    /// prove the backend respawns after a trap and invalidates old handles.
    fn flaky() -> Vec<u8> {
        wat::parse_str(format!(
            r#"
        (module
          (memory (export "memory") 1)
          (func (export "abi_version") (result i32) (i32.const {abi_version}))
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "dealloc") (param i32 i32))
          (func (export "invoke") (param $op i32) (param $ptr i32) (param $len i32) (result i64)
            (if (i32.eq (local.get $op) (i32.const {tessellate}))
              (then (loop $spin (br $spin))))
            (i32.store8 (i32.const 2048) (i32.const 0))
            (memory.copy (i32.const 2049) (local.get $ptr) (local.get $len))
            (i64.or
              (i64.shl (i64.const 2048) (i64.const 32))
              (i64.extend_i32_u (i32.add (local.get $len) (i32.const 1))))))
        "#,
            abi_version = abi::ABI_VERSION,
            tessellate = abi::Op::Tessellate.code()
        ))
        .unwrap()
    }

    #[test]
    fn respawns_after_a_trap_and_invalidates_stale_shapes() {
        let backend = Arc::new(OcctWasmBackend::from_bytes(&flaky()).unwrap());
        let shape = backend.shape(7);

        let worker = Arc::clone(&backend);
        let handle = std::thread::spawn(move || worker.call_raw(abi::Op::Tessellate.code(), b""));
        std::thread::sleep(std::time::Duration::from_millis(50));
        backend.cancel();
        assert!(
            matches!(handle.join().unwrap(), Err(HostError::Trap(_))),
            "the hung call must trap, not abort the process"
        );

        // The dead instance's handle must be rejected, never forwarded to a
        // fresh arena that could reuse its id.
        assert!(matches!(
            backend.shape_id(&shape),
            Err(HostError::StaleShape)
        ));

        // The next call transparently starts a new instance.
        assert_eq!(
            backend.call_raw(abi::Op::Ping.code(), b"ok").unwrap(),
            b"ok"
        );
    }

    /// A tiny guest that counts `DropShape` and returns the count on any other op.
    fn drop_counter() -> Vec<u8> {
        wat::parse_str(format!(
            r#"
        (module
          (memory (export "memory") 1)
          (global $drops (mut i32) (i32.const 0))
          (func (export "abi_version") (result i32) (i32.const {abi_version}))
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "dealloc") (param i32 i32))
          (func (export "invoke") (param $op i32) (param $ptr i32) (param $len i32) (result i64)
            (if (i32.eq (local.get $op) (i32.const {drop_id}))
              (then
                (global.set $drops (i32.add (global.get $drops) (i32.const 1)))
                (i32.store8 (i32.const 2048) (i32.const 0))
                (return
                  (i64.or
                    (i64.shl (i64.const 2048) (i64.const 32))
                    (i64.const 1)))))
            (i32.store8 (i32.const 2048) (i32.const 0))
            (i32.store8 (i32.const 2049) (global.get $drops))
            (i64.or
              (i64.shl (i64.const 2048) (i64.const 32))
              (i64.const 2))))
        "#,
            abi_version = abi::ABI_VERSION,
            drop_id = abi::Op::DropShape.code()
        ))
        .unwrap()
    }

    #[test]
    fn a_drop_after_an_idle_cancel_still_reaches_the_guest() {
        let backend = OcctWasmBackend::from_bytes(&drop_counter()).unwrap();
        let shape = backend.shape(7);
        // Cancelling while idle advances the epoch. The queued DropShape is a
        // new entry and must reset its deadline rather than inherit the
        // expired one; otherwise it traps and the worker is retired.
        backend.cancel();
        drop(shape);
        assert_eq!(
            backend.call_raw(abi::Op::Ping.code(), b"").unwrap(),
            vec![1]
        );
    }

    #[test]
    fn a_kernel_directory_needs_both_files() {
        let dir = std::env::temp_dir().join(format!("ferrocad-kernel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(KernelFiles::in_dir(&dir), None, "an empty directory");
        std::fs::write(dir.join(KERNEL_WASM), b"wasm").unwrap();
        assert_eq!(KernelFiles::in_dir(&dir), None, "no manifest");
        std::fs::write(dir.join(KERNEL_MANIFEST), b"{}").unwrap();

        let files = KernelFiles::in_dir(&dir).expect("both files present");
        assert_eq!(files.wasm, dir.join(KERNEL_WASM));
        assert_eq!(files.manifest, dir.join(KERNEL_MANIFEST));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typed_guest_refusals_keep_their_operation() {
        let error: GeomError = Box::new(HostError::GuestKernel {
            operation: "fillet".to_string(),
            message: "OCCT operation `fillet` did not complete".to_string(),
            exception: false,
        });
        assert_eq!(
            classify_host_error(&error),
            FailureKind::Kernel {
                operation: "fillet",
                message: "OCCT operation `fillet` did not complete".to_string(),
            }
        );

        let unknown: GeomError = Box::new(HostError::GuestKernel {
            operation: "make_solid".to_string(),
            message: "not done".to_string(),
            exception: true,
        });
        assert_eq!(
            classify_host_error(&unknown),
            FailureKind::Kernel {
                operation: "wasm",
                message: "not done".to_string(),
            }
        );
    }

    #[test]
    fn typed_guest_invalid_is_a_domain_failure() {
        let error: GeomError = Box::new(HostError::GuestInvalid {
            what: "null shape".to_string(),
            message: "invalid input: null shape".to_string(),
        });
        assert_eq!(
            classify_host_error(&error),
            FailureKind::Invalid {
                reason: InvalidReason::Other("null shape".to_string()),
                message: "invalid input: null shape".to_string(),
            }
        );
    }
}
