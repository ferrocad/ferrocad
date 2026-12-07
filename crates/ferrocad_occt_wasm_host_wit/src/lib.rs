//! The WIT kernel host for the OCCT bench.
//!
//! This is an experiment, not the product host. It provides two views of the
//! *same* kernel build:
//!
//! - [`RawKernel`] instantiates the core module directly and drives
//!   `alloc`/`dealloc`/`invoke`, the shipped raw ABI;
//! - [`KernelComponentHost`] instantiates the componentized form of that module
//!   and calls the WIT world in `ferrocad_occt_wasm/wit/bench.wit`.
//!
//! Both hosts run in-process on the same [`Engine`] configuration, so the bench
//! measures the interface delta, not a worker-thread round trip. (The shipped
//! [`ferrocad_occt_wasm_host::OcctWasmBackend`] adds a dedicated worker thread;
//! that is a separate cost and is deliberately not in this comparison.)
//!
//! A component's exports are only the world's exports, so the component cannot
//! reach the inner core module's raw `invoke`. `tessellate` is therefore in the
//! WIT world, and the cross-column agreement on it is the control that the two
//! instances run the same OCCT work.
#![cfg(feature = "component-model")]

use wasmtime::component::{Component, Linker as ComponentLinker, ResourceAny};
use wasmtime::{Engine, Memory, Module, Store, TypedFunc};

use abi::{WireDecode, WireEncode};
use ferrocad_occt_wasm_abi as abi;

wasmtime::component::bindgen!({
    path: "../ferrocad_occt_wasm/wit",
    world: "bench",
});

/// A host failure.
#[derive(Debug)]
pub enum Error {
    /// The module/component could not be loaded or instantiated.
    Load(String),
    /// A guest call trapped.
    Trap(String),
    /// The guest reported a kernel error.
    Kernel(String),
    /// The instance is gone and no replacement was made.
    Closed,
    /// The handle predates the current instance.
    StaleShape,
    /// The handle came from another host.
    WrongHost,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(message) => write!(formatter, "load: {message}"),
            Self::Trap(message) => write!(formatter, "trap: {message}"),
            Self::Kernel(message) => write!(formatter, "kernel: {message}"),
            Self::Closed => formatter.write_str("the component instance is not running"),
            Self::StaleShape => formatter.write_str("the handle belongs to a previous instance"),
            Self::WrongHost => formatter.write_str("the handle came from another host"),
        }
    }
}

impl std::error::Error for Error {}

fn load(error: impl std::fmt::Display) -> Error {
    Error::Load(error.to_string())
}

fn trap(error: impl std::fmt::Display) -> Error {
    Error::Trap(error.to_string())
}

/// One engine configuration for both columns.
///
/// `wasm_exceptions` is required: the kernel is built with `exnref`. The AOT
/// cache is best-effort; without it the first OCCT compile is minutes.
fn engine() -> Result<Engine, Error> {
    let mut config = wasmtime::Config::new();
    config.wasm_simd(true);
    config.wasm_exceptions(true);
    config.wasm_component_model(true);
    match wasmtime::Cache::from_file(None) {
        Ok(cache) => {
            config.cache(Some(cache));
        }
        Err(error) => eprintln!("wasmtime AOT cache disabled: {error}"),
    }
    Engine::new(&config).map_err(load)
}

/// The WIT column: the componentized kernel.
pub struct KernelComponentHost {
    store: Store<()>,
    bench: Bench,
}

impl KernelComponentHost {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let engine = engine()?;
        let component = Component::from_binary(&engine, bytes).map_err(load)?;
        let linker: ComponentLinker<()> = ComponentLinker::new(&engine);
        let mut store = Store::new(&engine, ());
        let bench = Bench::instantiate(&mut store, &component, &linker).map_err(load)?;
        Ok(Self { store, bench })
    }

    pub fn make_box(&mut self, length: f64, width: f64, height: f64) -> Result<ResourceAny, Error> {
        let kernel = self.bench.ferrocad_occt_bench_kernel();
        match kernel.call_make_box(&mut self.store, length, width, height) {
            Ok(result) => result.map_err(Error::Kernel),
            Err(error) => Err(trap(error)),
        }
    }

    pub fn fillet(
        &mut self,
        shape: ResourceAny,
        edges: Vec<String>,
        radius: f64,
    ) -> Result<ResourceAny, Error> {
        let kernel = self.bench.ferrocad_occt_bench_kernel();
        match kernel.call_fillet(&mut self.store, shape, &edges, radius) {
            Ok(result) => result.map_err(Error::Kernel),
            Err(error) => Err(trap(error)),
        }
    }

    pub fn fuse(
        &mut self,
        a: ResourceAny,
        b: ResourceAny,
        tolerance: f64,
    ) -> Result<ResourceAny, Error> {
        let kernel = self.bench.ferrocad_occt_bench_kernel();
        match kernel.call_fuse(&mut self.store, a, b, tolerance) {
            Ok(result) => result.map_err(Error::Kernel),
            Err(error) => Err(trap(error)),
        }
    }

    pub fn tessellate(
        &mut self,
        shape: ResourceAny,
        linear: f64,
        angular: f64,
        relative: bool,
    ) -> Result<Vec<u8>, Error> {
        let kernel = self.bench.ferrocad_occt_bench_kernel();
        match kernel.call_tessellate(&mut self.store, shape, linear, angular, relative) {
            Ok(result) => result.map_err(Error::Kernel),
            Err(error) => Err(trap(error)),
        }
    }

    pub fn save_shape(&mut self, shape: ResourceAny) -> Result<Vec<u8>, Error> {
        let kernel = self.bench.ferrocad_occt_bench_kernel();
        match kernel.call_save_shape(&mut self.store, shape) {
            Ok(result) => result.map_err(Error::Kernel),
            Err(error) => Err(trap(error)),
        }
    }

    /// Release the guest resource, running the guest destructor (`drop_shape`).
    pub fn drop_shape(&mut self, shape: ResourceAny) -> Result<(), Error> {
        shape.resource_drop(&mut self.store).map_err(trap)
    }
}

/// The raw column: the core module driven through `alloc`/`dealloc`/`invoke`.
pub struct RawKernel {
    store: Store<()>,
    memory: Memory,
    alloc: TypedFunc<u32, u32>,
    dealloc: TypedFunc<(u32, u32), ()>,
    invoke: TypedFunc<(u32, u32, u32), u64>,
}

impl RawKernel {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let engine = engine()?;
        let module = Module::from_binary(&engine, bytes).map_err(load)?;
        let mut store = Store::new(&engine, ());
        let linker: wasmtime::Linker<()> = wasmtime::Linker::new(&engine);
        let instance = linker.instantiate(&mut store, &module).map_err(load)?;

        // A core module instantiated directly does not run OCCT's constructors.
        if let Some(init) = instance.get_func(&mut store, "occt_init") {
            init.call(&mut store, &[], &mut []).map_err(trap)?;
        }

        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| Error::Load("kernel has no `memory` export".into()))?;
        let alloc = instance
            .get_typed_func::<u32, u32>(&mut store, "alloc")
            .map_err(load)?;
        let dealloc = instance
            .get_typed_func::<(u32, u32), ()>(&mut store, "dealloc")
            .map_err(load)?;
        let invoke = instance
            .get_typed_func::<(u32, u32, u32), u64>(&mut store, "invoke")
            .map_err(load)?;
        Ok(Self {
            store,
            memory,
            alloc,
            dealloc,
            invoke,
        })
    }

    /// Copy a request in, call `invoke`, copy the response out.
    pub fn call_raw(&mut self, op: u32, request: &[u8]) -> Result<Vec<u8>, Error> {
        let len = request.len() as u32;
        let ptr = self.alloc.call(&mut self.store, len).map_err(trap)?;
        if ptr == 0 && len != 0 {
            return Err(Error::Load("kernel `alloc` returned null".into()));
        }
        if len != 0 {
            self.memory
                .write(&mut self.store, ptr as usize, request)
                .map_err(trap)?;
        }
        let packed = self
            .invoke
            .call(&mut self.store, (op, ptr, len))
            .map_err(trap)?;
        let (response_ptr, response_len) = abi::unpack(packed);
        let response = if response_len == 0 {
            Vec::new()
        } else {
            let mut buffer = vec![0u8; response_len as usize];
            self.memory
                .read(&self.store, response_ptr as usize, &mut buffer)
                .map_err(trap)?;
            buffer
        };
        if response_len != 0 {
            let _ = self
                .dealloc
                .call(&mut self.store, (response_ptr, response_len));
        }
        if len != 0 {
            let _ = self.dealloc.call(&mut self.store, (ptr, len));
        }
        decode_response(&response)
    }

    pub fn exchange<O: abi::KernelOp>(
        &mut self,
        request: &O::Request,
    ) -> Result<O::Response, Error> {
        let body = self.call_raw(O::ID, &request.encode())?;
        O::Response::decode(&body).map_err(|error| Error::Kernel(error.to_string()))
    }

    pub fn make_box(
        &mut self,
        length: f64,
        width: f64,
        height: f64,
    ) -> Result<abi::ShapeId, Error> {
        self.exchange::<abi::MakeBox>(&abi::MakeBoxRequest {
            length,
            width,
            height,
        })
    }

    pub fn fillet(
        &mut self,
        shape: abi::ShapeId,
        edges: Vec<String>,
        radius: f64,
    ) -> Result<abi::ShapeId, Error> {
        self.exchange::<abi::Fillet>(&abi::FilletRequest {
            shape: shape.id,
            edges,
            radius,
        })
    }

    pub fn fuse(
        &mut self,
        a: abi::ShapeId,
        b: abi::ShapeId,
        tolerance: f64,
    ) -> Result<abi::ShapeId, Error> {
        self.exchange::<abi::Fuse>(&abi::BinaryRequest {
            a: a.id,
            b: b.id,
            tolerance,
        })
    }

    pub fn tessellate(
        &mut self,
        shape: abi::ShapeId,
        linear: f64,
        angular: f64,
        relative: bool,
    ) -> Result<abi::Mesh, Error> {
        self.exchange::<abi::Tessellate>(&abi::TessellateRequest {
            shape: shape.id,
            linear: Some(linear),
            angular,
            relative,
        })
    }

    pub fn save_shape(&mut self, shape: abi::ShapeId) -> Result<abi::RawBytes, Error> {
        self.exchange::<abi::SaveShape>(&abi::ShapeId { id: shape.id })
    }

    pub fn drop_shape(&mut self, shape: abi::ShapeId) -> Result<(), Error> {
        self.exchange::<abi::DropShape>(&shape).map(|_| ())
    }
}

fn decode_response(response: &[u8]) -> Result<Vec<u8>, Error> {
    match response.split_first() {
        Some((&abi::STATUS_OK, body)) => Ok(body.to_vec()),
        Some((&abi::STATUS_ERROR, message)) => {
            Err(Error::Kernel(String::from_utf8_lossy(message).into_owned()))
        }
        Some((&abi::STATUS_TYPED_ERROR, body)) => {
            let (_, _, message) =
                abi::decode_typed_error(body).map_err(|error| Error::Load(error.to_string()))?;
            Err(Error::Kernel(message.to_string()))
        }
        Some((&abi::STATUS_UNSUPPORTED, _)) => Err(Error::Kernel("unsupported operation".into())),
        _ => Err(Error::Load("empty kernel response".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_response_reads_a_typed_error() {
        let response = abi::typed_error(
            abi::GUEST_NOT_DONE,
            "fillet",
            "OCCT operation `fillet` did not complete",
        );
        match decode_response(&response) {
            Err(Error::Kernel(message)) => {
                assert_eq!(message, "OCCT operation `fillet` did not complete")
            }
            other => panic!("expected a kernel error, got {other:?}"),
        }
    }

    #[test]
    fn decode_response_keeps_the_plain_error_path() {
        let response = abi::error("wire failure");
        match decode_response(&response) {
            Err(Error::Kernel(message)) => assert_eq!(message, "wire failure"),
            other => panic!("expected a kernel error, got {other:?}"),
        }
    }
}
