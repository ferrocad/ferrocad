//! The Wasmtime component host for the WIT addon pilot.
//!
//! This is the pilot host, not the shipped one: `ferrocad_shell_wasm` runs the
//! core-wasm bundles on `wasmi`, which cannot run components. The crate is
//! empty unless the `component-model` feature is on.
//!
//! The lifecycle is the deliverable. The shipped addon host has no
//! generation/respawn: a trapped bundle leaves its store poisoned. Here a trap
//! retires the instance (the store and its resources are dropped), the next
//! call spawns a fresh one, and a host-side [`ShapeId`] carries the instance
//! token and generation so an old handle is rejected before it reaches the new
//! store. The token also refuses a handle from *another* host, which is the
//! cross-backend collision the kernel host has to guard against too.
#![cfg(feature = "component-model")]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use wasmtime::component::{Component, Linker, ResourceAny};
use wasmtime::{Engine, Store};

wasmtime::component::bindgen!({
    path: "../ferrocad_addon_component/wit",
    world: "addon",
});

use self::exports::ferrocad::addon_component::api::Command;

/// The document API the guest sees. The verbs stay JSON; this only types the
/// transport, exactly as the WIT `document.call` import does.
pub type DocumentFn = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// A host handle to a guest resource.
///
/// It is not the Wasmtime `Resource`; the resource lives in the instance's
/// store and is dropped with it. `token` names the host instance and
/// `generation` names the kernel instance, so a handle cannot be used after a
/// respawn or against another host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeId {
    pub token: u64,
    pub generation: u64,
    pub id: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The component could not be loaded or linked.
    Load(String),
    /// The guest trapped; the instance was retired.
    Trap(String),
    /// The instance is gone and no replacement was made.
    Closed,
    /// The handle's generation predates the current instance.
    StaleShape,
    /// The handle came from a different host.
    WrongHost,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(message) => write!(formatter, "component load: {message}"),
            Self::Trap(message) => write!(formatter, "component trapped: {message}"),
            Self::Closed => formatter.write_str("the component instance is not running"),
            Self::StaleShape => formatter.write_str("the shape belongs to a previous instance"),
            Self::WrongHost => formatter.write_str("the shape came from another host"),
        }
    }
}

impl std::error::Error for Error {}

struct HostState {
    document: DocumentFn,
    calls: u32,
}

impl crate::ferrocad::addon_component::document::Host for HostState {
    fn call(&mut self, request: String) -> String {
        self.calls += 1;
        (self.document)(&request)
    }
}

/// A named getter, not a closure: `add_to_linker`'s generated `D` needs a
/// concrete type (the spike hit this).
fn host_state(state: &mut HostState) -> &mut HostState {
    state
}

struct Live {
    store: Store<HostState>,
    addon: Addon,
    generation: u64,
    next_shape: u32,
    /// Keep each resource alive for the instance; the handle id is the key.
    /// Wasmtime represents an exported resource as an opaque `ResourceAny`.
    shapes: HashMap<u32, (u32, ResourceAny)>,
}

/// One host. The `token` is process-unique so two hosts can never accept each
/// other's handles, even at generation 1.
pub struct ComponentAddonHost {
    token: u64,
    engine: Engine,
    component: Component,
    linker: Linker<HostState>,
    document: DocumentFn,
    live: Option<Live>,
    generation: u64,
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

impl ComponentAddonHost {
    /// Load a component. The instance is created lazily on the first call.
    pub fn open(
        bytes: &[u8],
        document: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let engine = Engine::default();
        let component =
            Component::from_binary(&engine, bytes).map_err(|error| Error::Load(error.to_string()))?;
        let mut linker: Linker<HostState> = Linker::new(&engine);
        Addon::add_to_linker::<HostState, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            host_state,
        )
        .map_err(|error| Error::Load(error.to_string()))?;
        Ok(Self {
            token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
            engine,
            component,
            linker,
            document: Arc::new(document),
            live: None,
            generation: 1,
        })
    }

    /// The current instance generation. Increments when a trap retires it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn ensure_live(&mut self) -> Result<(), Error> {
        if self.live.is_some() {
            return Ok(());
        }
        let host = HostState {
            document: Arc::clone(&self.document),
            calls: 0,
        };
        let mut store = Store::new(&self.engine, host);
        let addon = Addon::instantiate(&mut store, &self.component, &self.linker)
            .map_err(|error| Error::Load(error.to_string()))?;
        self.live = Some(Live {
            store,
            addon,
            generation: self.generation,
            next_shape: 1,
            shapes: HashMap::new(),
        });
        Ok(())
    }

    /// Drop the instance and its resources; the next call respawns one.
    fn retire(&mut self) {
        self.live = None;
        self.generation = self.generation.wrapping_add(1);
    }

    fn call<T>(&mut self, run: impl FnOnce(&mut Live) -> wasmtime::Result<T>) -> Result<T, Error> {
        self.ensure_live()?;
        let outcome = {
            let live = self.live.as_mut().expect("ensure_live made one");
            run(live)
        };
        match outcome {
            Ok(value) => Ok(value),
            Err(error) => {
                self.retire();
                Err(Error::Trap(error.to_string()))
            }
        }
    }

    pub fn commands(&mut self) -> Result<Vec<Command>, Error> {
        self.call(|live| live.addon.ferrocad_addon_component_api().call_commands(&mut live.store))
    }

    pub fn run(&mut self, id: &str) -> Result<bool, Error> {
        self.call(|live| {
            live.addon
                .ferrocad_addon_component_api()
                .call_run(&mut live.store, id)
        })
    }

    /// Create a guest resource. The host keeps it for the instance's lifetime.
    pub fn make_shape(&mut self, entity: u32) -> Result<ShapeId, Error> {
        self.ensure_live()?;
        let outcome = {
            let live = self.live.as_mut().expect("ensure_live made one");
            live.addon
                .ferrocad_addon_component_api()
                .call_make_shape(&mut live.store, entity)
        };
        match outcome {
            Ok(resource) => {
                let live = self.live.as_mut().expect("ensure_live made one");
                let id = live.next_shape;
                live.next_shape = live.next_shape.wrapping_add(1);
                live.shapes.insert(id, (entity, resource));
                Ok(ShapeId {
                    token: self.token,
                    generation: live.generation,
                    id,
                })
            }
            Err(error) => {
                self.retire();
                Err(Error::Trap(error.to_string()))
            }
        }
    }

    /// Read the entity a live handle was created with. A stale or foreign
    /// handle is rejected before it reaches the store.
    pub fn probe(&self, shape: ShapeId) -> Result<u32, Error> {
        if shape.token != self.token {
            return Err(Error::WrongHost);
        }
        if shape.generation != self.generation {
            return Err(Error::StaleShape);
        }
        let live = self.live.as_ref().ok_or(Error::Closed)?;
        live.shapes
            .get(&shape.id)
            .map(|(entity, _)| *entity)
            .ok_or(Error::StaleShape)
    }
}
