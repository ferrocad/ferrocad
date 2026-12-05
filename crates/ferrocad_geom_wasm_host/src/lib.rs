//! The backend-neutral Wasmtime component host for FerroCAD's geometry seam.
//!
//! [`WasmGeometryHost`] runs any component that exports [`ferrocad:geometry@0.1.0`]
//! and exposes it as a [`ferrocad_geom::GeometryBackend`]. The only geometry
//! dependency is the neutral seam, so the same host drives an OCCT component, a
//! different kernel's component, or the tiny checked-in test fixture.
//!
//! The lifecycle model is the one proven by the addon pilot and the OCCT bench
//! host: a trap retires the store and bumps the generation; a handle from a
//! previous generation is [`Error::StaleShape`] and a handle from another host
//! is [`Error::WrongHost`], both rejected before the store is touched.
//!
//! Three details make the host safe to hand out as a `Send + Sync` backend:
//!
//! - **The store lives on a worker thread.** Calls are jobs on a channel; a
//!   `Shape` handle is just a lease, so it can still be dropped anywhere.
//! - **Drops never touch the store.** Dropping a [`ferrocad_geom::Shape`] only
//!   pushes its lease onto a small pending queue; the worker drains that queue
//!   at the start of its next call. A lease dropped after a respawn is skipped,
//!   so it cannot release a resource that now belongs to the new instance (ids
//!   restart at 1 after a retire).
//! - **Cancellation is epoch-based.** [`WasmGeometryHost::cancel`] interrupts
//!   the in-flight guest at its next epoch check; an idle cancel is a no-op.
//!   Cancellation is best effort: an operation that never reaches another
//!   epoch check runs to completion.
//!
//! `component-model` is opt-in: without it the crate compiles empty and no
//! Wasmtime is built.
#![cfg(feature = "component-model")]

pub mod echo;
pub mod geometry;

pub use geometry::{GuestError, WasmGeometryHost};

/// A host failure.
///
/// `Guest` carries the WIT `error` variant from a geometry guest; the rest are
/// host-lifecycle failures and traps.
#[derive(Debug)]
pub enum Error {
    /// The module/component could not be loaded or instantiated.
    Load(String),
    /// A guest call trapped; the store was retired.
    Trap(String),
    /// A guest-side message that is not the geometry `error` variant (the echo
    /// fixture's `result<_, string>` uses this).
    Kernel(String),
    /// The geometry guest reported a kernel/user error.
    Guest(geometry::GuestError),
    /// The call was interrupted by [`WasmGeometryHost::cancel`].
    Cancelled,
    /// The instance is gone and no replacement was made.
    Closed,
    /// The handle predates the current instance.
    StaleShape,
    /// The handle came from another host.
    WrongHost,
    /// A sub-element view is not an owned resource and cannot be used here.
    SubShape,
    /// The handle was not created by this host's backend.
    ForeignShape,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(message) => write!(formatter, "load: {message}"),
            Self::Trap(message) => write!(formatter, "trap: {message}"),
            Self::Kernel(message) => write!(formatter, "kernel: {message}"),
            Self::Guest(error) => write!(formatter, "guest: {error:?}"),
            Self::Cancelled => formatter.write_str("the call was cancelled"),
            Self::Closed => formatter.write_str("the component instance is not running"),
            Self::StaleShape => formatter.write_str("the handle belongs to a previous instance"),
            Self::WrongHost => formatter.write_str("the handle came from another host"),
            Self::SubShape => formatter.write_str("a sub-element view is not an owned shape"),
            Self::ForeignShape => formatter.write_str("the handle came from another backend"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn load(error: impl std::fmt::Display) -> Error {
    Error::Load(error.to_string())
}

pub(crate) fn trap(error: impl std::fmt::Display) -> Error {
    Error::Trap(error.to_string())
}

/// One engine configuration for every host in this crate.
///
/// `wasm_exceptions` is required by an exnref guest (the OCCT kernel); enabling
/// it is harmless for a fixture. The AOT cache is best effort: without it a
/// large kernel recompiles on every process start.
pub(crate) fn engine() -> Result<wasmtime::Engine, Error> {
    let mut config = wasmtime::Config::new();
    config.wasm_simd(true);
    config.wasm_exceptions(true);
    config.wasm_component_model(true);
    // `WasmGeometryHost::cancel` interrupts an in-flight call through epochs.
    config.epoch_interruption(true);
    match wasmtime::Cache::from_file(None) {
        Ok(cache) => {
            config.cache(Some(cache));
        }
        Err(error) => eprintln!("wasmtime AOT cache disabled: {error}"),
    }
    wasmtime::Engine::new(&config).map_err(load)
}
