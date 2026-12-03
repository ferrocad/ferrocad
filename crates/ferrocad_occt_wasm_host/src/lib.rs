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
//! Current coverage: box, fuse/cut, fillet, tessellation, element enumeration
//! and resolution, BRep and STEP round-trips, and placement/relocation.

#![cfg(not(target_arch = "wasm32"))]

use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use ferrocad_geom::{
    Capabilities, ElementKind, ElementRef, GeomError, GeometryBackend, History, OpResult, Shape,
    Tessellation, TessellationOptions,
};
use ferrocad_occt_artifacts::KernelManifest;
use ferrocad_occt_wasm_abi as abi;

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
    /// The guest produced a malformed response.
    Protocol(&'static str),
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
            Self::Protocol(message) => write!(f, "kernel protocol error: {message}"),
            Self::WrongBackend => f.write_str("shape does not belong to the wasm kernel"),
        }
    }
}

impl std::error::Error for HostError {}

pub type HostResult<T> = Result<T, HostError>;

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

/// The application-facing backend. Cheap to share behind `Arc`.
pub struct OcctWasmBackend {
    engine: Arc<wasmtime::Engine>,
    commands: mpsc::Sender<Command>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl OcctWasmBackend {
    /// Compile `module` and start the kernel worker.
    pub fn from_bytes(module: &[u8]) -> HostResult<Self> {
        let engine = Arc::new(engine()?);
        let module = wasmtime::Module::new(&engine, module)
            .map_err(|error| HostError::Instantiate(error.to_string()))?;
        let (commands, receiver) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker_engine = Arc::clone(&engine);
        let worker = std::thread::Builder::new()
            .name("fc-occt-wasm".to_string())
            .spawn(move || worker_loop(worker_engine, module, receiver, ready_tx))
            .map_err(|error| HostError::Worker(error.to_string()))?;
        ready_rx
            .recv()
            .map_err(|_| HostError::Worker("worker exited during initialization".to_string()))??;
        Ok(Self {
            engine,
            commands,
            worker: Mutex::new(Some(worker)),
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

    /// Abort a hung operation. Epoch interruption is a wasm trap: the process
    /// survives, but the guest instance may be left inconsistent.
    ///
    /// TODO: respawn the worker and invalidate the shape arena after a trap,
    /// instead of reusing the store; callers must currently recreate the
    /// backend if it becomes unusable.
    pub fn cancel(&self) {
        self.engine.increment_epoch();
    }

    fn call(&self, op: abi::Op, request: &[u8]) -> HostResult<Vec<u8>> {
        let (reply, response) = mpsc::sync_channel(1);
        self.commands
            .send(Command::Invoke {
                op: op as u32,
                request: request.to_vec(),
                reply,
            })
            .map_err(|_| HostError::Closed)?;
        response.recv().map_err(|_| HostError::Closed)?
    }

    fn shape(&self, id: u32) -> Shape {
        Shape::new(WasmShape::new(id, &self.commands))
    }

    fn shape_id(shape: &Shape) -> HostResult<u32> {
        shape
            .downcast_ref::<WasmShape>()
            .map(WasmShape::id)
            .ok_or(HostError::WrongBackend)
    }

    fn binary(&self, op: abi::Op, a: &Shape, b: &Shape, tolerance: f64) -> HostResult<u32> {
        let mut request = abi::Writer::new();
        request
            .u32(Self::shape_id(a)?)
            .u32(Self::shape_id(b)?)
            .f64(tolerance);
        let response = self.call(op, &request.finish())?;
        read_u32(&response)
    }

    fn moved(
        &self,
        op: abi::Op,
        shape: &Shape,
        placement: &ferrocad_types::Placement,
    ) -> HostResult<Shape> {
        let mut request = abi::Writer::new();
        request.u32(Self::shape_id(shape)?);
        abi::write_placement(&mut request, placement);
        let response = self.call(op, &request.finish())?;
        Ok(self.shape(read_u32(&response)?))
    }
}

impl Drop for OcctWasmBackend {
    fn drop(&mut self) {
        // A hung call must not make the backend un-droppable.
        self.engine.increment_epoch();
        let _ = self.commands.send(Command::Shutdown);
        if let Ok(mut worker) = self.worker.lock()
            && let Some(handle) = worker.take()
        {
            let _ = handle.join();
        }
    }
}

impl GeometryBackend for OcctWasmBackend {
    fn make_box(&self, length: f64, width: f64, height: f64) -> Result<Shape, GeomError> {
        let mut request = abi::Writer::new();
        request.f64(length).f64(width).f64(height);
        let response = self.call(abi::Op::MakeBox, &request.finish())?;
        Ok(self.shape(read_u32(&response)?))
    }

    fn tessellate(
        &self,
        shape: &Shape,
        options: &TessellationOptions,
    ) -> Result<Tessellation, GeomError> {
        let mut request = abi::Writer::new();
        request
            .u32(Self::shape_id(shape)?)
            .opt_f64(options.linear_deflection)
            .f64(options.angular_deflection)
            .u8(options.relative as u8);
        let response = self.call(abi::Op::Tessellate, &request.finish())?;
        Ok(abi::decode_tessellation(&response).map_err(protocol)?)
    }

    fn fuse(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let id = self.binary(abi::Op::Fuse, a, b, tolerance)?;
        Ok(OpResult::new(self.shape(id), History::default()))
    }

    fn cut(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let id = self.binary(abi::Op::Cut, a, b, tolerance)?;
        Ok(OpResult::new(self.shape(id), History::default()))
    }

    fn fillet(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, GeomError> {
        let mut request = abi::Writer::new();
        request.u32(Self::shape_id(shape)?).u32(edges.len() as u32);
        for edge in edges {
            request.string(&edge.name);
        }
        request.f64(radius);
        let response = self.call(abi::Op::Fillet, &request.finish())?;
        Ok(OpResult::new(
            self.shape(read_u32(&response)?),
            History::default(),
        ))
    }

    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape> {
        let mut request = abi::Writer::new();
        request.u32(Self::shape_id(shape).ok()?).string(name);
        let response = self.call(abi::Op::Resolve, &request.finish()).ok()?;
        let mut reader = abi::Reader::new(&response);
        match reader.u8().ok()? {
            0 => None,
            1 => Some(self.shape(reader.u32().ok()?)),
            _ => None,
        }
    }

    fn place(
        &self,
        shape: &Shape,
        placement: &ferrocad_types::Placement,
    ) -> Result<Shape, GeomError> {
        Ok(self.moved(abi::Op::Place, shape, placement)?)
    }

    fn relocate(
        &self,
        shape: &Shape,
        placement: &ferrocad_types::Placement,
    ) -> Result<Shape, GeomError> {
        Ok(self.moved(abi::Op::Relocate, shape, placement)?)
    }

    fn save_shape(&self, shape: &Shape) -> Vec<u8> {
        let Ok(id) = Self::shape_id(shape) else {
            return Vec::new();
        };
        let mut request = abi::Writer::new();
        request.u32(id);
        self.call(abi::Op::SaveShape, &request.finish())
            .unwrap_or_default()
    }

    fn load_shape(&self, bytes: &[u8]) -> Option<Shape> {
        let mut request = abi::Writer::new();
        request.raw_bytes(bytes);
        let response = self.call(abi::Op::LoadShape, &request.finish()).ok()?;
        Some(self.shape(read_u32(&response).ok()?))
    }

    fn step_bytes(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        let mut request = abi::Writer::new();
        request.u32(Self::shape_id(shape)?);
        Ok(self.call(abi::Op::StepBytes, &request.finish())?)
    }

    fn from_step_bytes(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        let mut request = abi::Writer::new();
        request.raw_bytes(bytes);
        let response = self.call(abi::Op::FromStepBytes, &request.finish())?;
        Ok(self.shape(read_u32(&response)?))
    }

    fn elements(&self, shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(id) = Self::shape_id(shape) else {
            return Vec::new();
        };
        let mut request = abi::Writer::new();
        request.u32(id).u8(kind_code(kind));
        let Ok(response) = self.call(abi::Op::Elements, &request.finish()) else {
            return Vec::new();
        };
        let mut reader = abi::Reader::new(&response);
        let Ok(count) = reader.u32() else {
            return Vec::new();
        };
        let mut elements = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let Ok(name) = reader.string() else { break };
            let Ok(shape_id) = reader.u32() else { break };
            elements.push(ElementRef {
                shape: self.shape(shape_id),
                name,
            });
        }
        elements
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
    module: wasmtime::Module,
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
                let poisoned = matches!(result, Err(HostError::Panic(_)));
                let _ = reply.send(result);
                if poisoned {
                    // TODO: respawn the worker and invalidate the shape arena.
                    // Until then the worker is dead, so callers must recreate
                    // the backend instead of reusing a possibly corrupt store.
                    break;
                }
            }
            Command::DropShape(id) => {
                if matches!(
                    call_host(&mut host, abi::Op::DropShape as u32, &id.to_le_bytes()),
                    Err(HostError::Panic(_))
                ) {
                    break;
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

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_string()
    }
}

fn read_u32(response: &[u8]) -> HostResult<u32> {
    let mut reader = abi::Reader::new(response);
    reader.u32().map_err(protocol)
}

fn protocol(error: abi::WireError) -> HostError {
    HostError::Protocol(error.0)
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

/// One shape id in the guest arena, reference-counted by [`WasmShape`] clones.
struct ShapeLease {
    id: u32,
    commands: mpsc::Sender<Command>,
}

impl Drop for ShapeLease {
    fn drop(&mut self) {
        // Fire-and-forget: the worker may already be gone at shutdown.
        let _ = self.commands.send(Command::DropShape(self.id));
    }
}

#[derive(Clone)]
struct WasmShape {
    lease: Arc<ShapeLease>,
}

impl WasmShape {
    fn new(id: u32, commands: &mpsc::Sender<Command>) -> Self {
        Self {
            lease: Arc::new(ShapeLease {
                id,
                commands: commands.clone(),
            }),
        }
    }

    fn id(&self) -> u32 {
        self.lease.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny freestanding module: `invoke` echoes the request with a status
    /// byte, so the transport can be tested without OCCT.
    const ECHO: &str = r#"
        (module
          (memory (export "memory") 1)
          (func (export "alloc") (param $len i32) (result i32)
            (i32.const 1024))
          (func (export "dealloc") (param i32 i32))
          (func (export "invoke") (param $op i32) (param $ptr i32) (param $len i32) (result i64)
            (i32.store8 (i32.const 2048) (i32.const 0))
            (memory.copy (i32.const 2049) (local.get $ptr) (local.get $len))
            (i64.or
              (i64.shl (i64.const 2048) (i64.const 32))
              (i64.extend_i32_u (i32.add (local.get $len) (i32.const 1))))))
    "#;

    #[test]
    fn echoes_a_request_through_the_worker() {
        let backend = OcctWasmBackend::from_bytes(&wat::parse_str(ECHO).unwrap()).unwrap();
        let response = backend.call(abi::Op::Ping, b"hello").unwrap();
        assert_eq!(response, b"hello");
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
        let wasm = wat::parse_str(ECHO).unwrap();
        let manifest = manifest_for(&wasm);
        let backend = OcctWasmBackend::from_verified(&manifest, &wasm).unwrap();
        assert_eq!(backend.call(abi::Op::Ping, b"hi").unwrap(), b"hi");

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
        let backend = OcctWasmBackend::from_bytes(&wat::parse_str(ECHO).unwrap()).unwrap();
        let shape = backend.shape(7);
        drop(shape);
        // A later call still works, proving the drop enqueued rather than deadlocked.
        assert_eq!(backend.call(abi::Op::Ping, b"x").unwrap(), b"x");
    }

    /// `invoke` never returns, so only epoch interruption can stop it.
    const SPIN: &str = r#"
        (module
          (memory (export "memory") 1)
          (func (export "alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "dealloc") (param i32 i32))
          (func (export "invoke") (param i32 i32 i32) (result i64)
            (loop $spin (br $spin))
            (i64.const 0)))
    "#;

    #[test]
    fn cancel_interrupts_a_hung_call() {
        let backend =
            Arc::new(OcctWasmBackend::from_bytes(&wat::parse_str(SPIN).unwrap()).unwrap());
        let worker = Arc::clone(&backend);
        let handle = std::thread::spawn(move || worker.call(abi::Op::Ping, b""));
        std::thread::sleep(std::time::Duration::from_millis(50));
        backend.cancel();
        let result = handle.join().unwrap();
        assert!(matches!(result, Err(HostError::Trap(_))), "{result:?}");
    }
}
