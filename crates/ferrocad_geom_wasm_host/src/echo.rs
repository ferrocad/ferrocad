//! A fast lifecycle host on the echo fixture.
//!
//! The OCCT bench host takes minutes to compile its 30 MB modules, which makes
//! it useless for routine lifecycle tests. This host runs the tiny
//! `ferrocad:occt-echo` component (a `shape` resource, no geometry) and carries
//! the same token/generation/lease model the kernel WIT host needs:
//!
//! - a trap retires the store and increments the generation;
//! - a [`ShapeLease`] remembers the host token and generation, so a handle from
//!   before a respawn is [`Error::StaleShape`] and a handle from another host
//!   is [`Error::WrongHost`], both rejected before the store is touched;
//! - `drop_shape` calls `ResourceAny::resource_drop`, which runs the guest
//!   destructor (observable through `live_count`).
//!
//! The fixture's world is deliberately shaped like the bench world's resource,
//! so the machinery ports to `WasmGeometryHost` without redesign.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use wasmtime::component::{Component, Linker, ResourceAny};
use wasmtime::{Engine, Store};

use crate::{Error, engine, load};

wasmtime::component::bindgen!({
    path: "fixtures/echo/wit",
    world: "echo",
});

/// A host-side handle to a guest resource.
///
/// `token` names the host instance and `generation` names the guest instance.
/// The lease is not the Wasmtime handle; the resource lives in the instance's
/// store and is dropped with it, or explicitly by [`EchoHost::drop_shape`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeLease {
    pub token: u64,
    pub generation: u64,
    pub id: u32,
}

struct Live {
    store: Store<()>,
    world: Echo,
    generation: u64,
    next: u32,
    shapes: HashMap<u32, ResourceAny>,
}

/// The echo lifecycle host. One per instance tree; the token is process-unique.
pub struct EchoHost {
    token: u64,
    engine: Engine,
    component: Component,
    linker: Linker<()>,
    live: Option<Live>,
    generation: u64,
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

impl EchoHost {
    /// Load the echo component. The instance is created lazily on first use.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let engine = engine()?;
        let component = Component::from_binary(&engine, bytes).map_err(load)?;
        let linker: Linker<()> = Linker::new(&engine);
        Ok(Self {
            token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
            engine,
            component,
            linker,
            live: None,
            generation: 1,
        })
    }

    /// The current instance generation. Increments when a trap retires it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether an instance is currently running.
    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    fn ensure_live(&mut self) -> Result<(), Error> {
        if self.live.is_some() {
            return Ok(());
        }
        let mut store = Store::new(&self.engine, ());
        // The shared engine enables epoch interruption for the geometry host;
        // the echo fixture never cancels, so give it an effectively infinite
        // deadline (a 0 deadline traps immediately).
        store.set_epoch_deadline(u64::MAX / 2);
        let world = Echo::instantiate(&mut store, &self.component, &self.linker).map_err(load)?;
        self.live = Some(Live {
            store,
            world,
            generation: self.generation,
            next: 1,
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

    /// Create a resource. The host keeps it until `drop_shape` or retirement.
    pub fn make_shape(&mut self, id: u32) -> Result<ShapeLease, Error> {
        self.ensure_live()?;
        let outcome = {
            let live = self.live.as_mut().expect("ensure_live made one");
            live.world
                .ferrocad_occt_echo_kernel()
                .call_make_shape(&mut live.store, id)
        };
        match outcome {
            Ok(Ok(resource)) => {
                let live = self.live.as_mut().expect("ensure_live made one");
                let id = live.next;
                live.next = live.next.wrapping_add(1);
                live.shapes.insert(id, resource);
                Ok(ShapeLease {
                    token: self.token,
                    generation: live.generation,
                    id,
                })
            }
            Ok(Err(message)) => Err(Error::Kernel(message)),
            Err(error) => {
                self.retire();
                Err(Error::Trap(error.to_string()))
            }
        }
    }

    /// Check token and generation, then look the resource up. A stale or
    /// foreign handle never reaches the store.
    fn resolve(&self, lease: ShapeLease) -> Result<ResourceAny, Error> {
        if lease.token != self.token {
            return Err(Error::WrongHost);
        }
        if lease.generation != self.generation {
            return Err(Error::StaleShape);
        }
        let live = self.live.as_ref().ok_or(Error::Closed)?;
        live.shapes.get(&lease.id).copied().ok_or(Error::StaleShape)
    }

    /// Read the id back through a borrow.
    pub fn shape_id(&mut self, lease: ShapeLease) -> Result<u32, Error> {
        let resource = self.resolve(lease)?;
        self.call(|live| {
            live.world
                .ferrocad_occt_echo_kernel()
                .call_shape_id(&mut live.store, resource)
        })
    }

    /// Live handles in the current instance (the guest destructor count).
    pub fn live_count(&mut self) -> Result<u32, Error> {
        self.call(|live| {
            live.world
                .ferrocad_occt_echo_kernel()
                .call_live_count(&mut live.store)
        })
    }

    /// Call the guest's deliberate trap. The instance is retired.
    pub fn trap(&mut self) -> Result<(), Error> {
        self.call(|live| {
            live.world
                .ferrocad_occt_echo_kernel()
                .call_trap(&mut live.store)
        })
    }

    /// Release a resource, running the guest destructor.
    pub fn drop_shape(&mut self, lease: ShapeLease) -> Result<(), Error> {
        if lease.token != self.token {
            return Err(Error::WrongHost);
        }
        if lease.generation != self.generation {
            return Err(Error::StaleShape);
        }
        let live = self.live.as_mut().ok_or(Error::Closed)?;
        let resource = live.shapes.remove(&lease.id).ok_or(Error::StaleShape)?;
        resource
            .resource_drop(&mut live.store)
            .map_err(|error| Error::Trap(error.to_string()))
    }
}
