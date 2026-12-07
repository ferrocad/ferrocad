//! The Wasmtime implementation of [`WasmModuleHost`].
//!
//! The [`Store`] and the [`Instance`] handles live here and never leave the
//! worker thread, which is what makes the trait `!Send` in practice.

use wasmtime::{Engine, Linker, Memory, Module, Store, TypedFunc};

use crate::{HostError, HostResult, WasmModuleHost};
use ferrocad_occt_wasm_abi as abi;

pub(crate) struct WasmtimeHost {
    store: Store<()>,
    memory: Memory,
    alloc: TypedFunc<u32, u32>,
    dealloc: TypedFunc<(u32, u32), ()>,
    invoke: TypedFunc<(u32, u32, u32), u64>,
}

impl WasmtimeHost {
    pub(crate) fn instantiate(engine: &Engine, module: &Module) -> HostResult<Self> {
        let mut store = Store::new(engine, ());
        // One epoch is enough: every host entry resets its deadline, so a
        // cancel advances the engine and trips the in-flight call. Queued
        // teardown drops after a cancel are new calls, not cancelled work.
        store.set_epoch_deadline(1);
        let linker = Linker::new(engine);
        let instance = linker
            .instantiate(&mut store, module)
            .map_err(|error| HostError::Instantiate(error.to_string()))?;

        // Run OCCT's C++ constructors once, before any geometry call.
        if let Some(init) = instance.get_func(&mut store, "occt_init") {
            init.call(&mut store, &[], &mut [])
                .map_err(|error| HostError::Trap(error.to_string()))?;
        }

        // Coarse wire-framing check. A guest that does not match is refused, so a
        // dynamic `.wasm` swap cannot silently misinterpret the framing.
        let version = instance
            .get_typed_func::<(), u32>(&mut store, "abi_version")
            .map_err(|_| HostError::Instantiate("kernel has no `abi_version` export".into()))?;
        let guest = version
            .call(&mut store, ())
            .map_err(|error| HostError::Trap(error.to_string()))?;
        let host = u32::from(abi::ABI_VERSION);
        if guest != host {
            return Err(HostError::Instantiate(format!(
                "kernel ABI version {guest} != host {host}"
            )));
        }

        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or(HostError::Protocol("kernel has no `memory` export"))?;
        let alloc = instance
            .get_typed_func::<u32, u32>(&mut store, "alloc")
            .map_err(|_| HostError::Protocol("kernel has no `alloc` export"))?;
        let dealloc = instance
            .get_typed_func::<(u32, u32), ()>(&mut store, "dealloc")
            .map_err(|_| HostError::Protocol("kernel has no `dealloc` export"))?;
        let invoke = instance
            .get_typed_func::<(u32, u32, u32), u64>(&mut store, "invoke")
            .map_err(|_| HostError::Protocol("kernel has no `invoke` export"))?;

        Ok(Self {
            store,
            memory,
            alloc,
            dealloc,
            invoke,
        })
    }

    /// Reset the cancellation deadline for a new guest entry.
    ///
    /// An epoch increment cancels the call that is executing when it happens.
    /// A later entry (a normal call, or an internal `DropShape` after teardown)
    /// must not inherit the already-expired deadline.
    fn reset_epoch(&mut self) {
        self.store.set_epoch_deadline(1);
    }

    /// Copy a request in, call `invoke`, and copy the response out.
    pub(crate) fn call(&mut self, op: u32, request: &[u8]) -> HostResult<Vec<u8>> {
        self.reset_epoch();
        let len = request.len() as u32;
        let ptr = self.alloc.call(&mut self.store, len).map_err(trap)?;
        if ptr == 0 && len != 0 {
            return Err(HostError::Protocol("kernel `alloc` returned null"));
        }
        if len != 0 {
            self.memory
                .write(&mut self.store, ptr as usize, request)
                .map_err(memory)?;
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
                .map_err(memory)?;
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

        decode(&response, op_name(op))
    }
}

/// The wire name for diagnostics, or a generic label for an unknown id.
fn op_name(op: u32) -> &'static str {
    abi::Op::from_u32(op).map_or("unknown op", |op| op.name())
}

impl WasmModuleHost for WasmtimeHost {
    fn alloc(&mut self, len: u32) -> HostResult<u32> {
        self.reset_epoch();
        self.alloc.call(&mut self.store, len).map_err(trap)
    }

    fn dealloc(&mut self, ptr: u32, len: u32) {
        self.reset_epoch();
        let _ = self.dealloc.call(&mut self.store, (ptr, len));
    }

    fn write_bytes(&mut self, ptr: u32, data: &[u8]) -> HostResult<()> {
        self.memory
            .write(&mut self.store, ptr as usize, data)
            .map_err(memory)
    }

    fn read_bytes(&self, ptr: u32, len: u32) -> HostResult<Vec<u8>> {
        let mut buffer = vec![0u8; len as usize];
        self.memory
            .read(&self.store, ptr as usize, &mut buffer)
            .map_err(memory)?;
        Ok(buffer)
    }

    fn invoke(&mut self, op_id: u32, req_ptr: u32, req_len: u32) -> HostResult<(u32, u32)> {
        self.reset_epoch();
        let packed = self
            .invoke
            .call(&mut self.store, (op_id, req_ptr, req_len))
            .map_err(trap)?;
        Ok(abi::unpack(packed))
    }
}

fn trap(error: impl std::fmt::Display) -> HostError {
    HostError::Trap(error.to_string())
}

fn memory(error: impl std::fmt::Display) -> HostError {
    HostError::Memory(error.to_string())
}

fn decode(response: &[u8], unsupported: &'static str) -> HostResult<Vec<u8>> {
    match response.split_first() {
        Some((&abi::STATUS_OK, body)) => Ok(body.to_vec()),
        Some((&abi::STATUS_ERROR, message)) => Err(HostError::Kernel(
            String::from_utf8_lossy(message).into_owned(),
        )),
        Some((&abi::STATUS_TYPED_ERROR, body)) => Err(decode_typed_error(body)?),
        Some((&abi::STATUS_UNSUPPORTED, _)) => Err(HostError::Unsupported(unsupported)),
        _ => Err(HostError::Protocol("empty kernel response")),
    }
}

/// Decode `STATUS_TYPED_ERROR` into the host's typed variants.
fn decode_typed_error(body: &[u8]) -> HostResult<HostError> {
    let (kind, label, message) =
        abi::decode_typed_error(body).map_err(|error| HostError::Protocol(error.0))?;
    match kind {
        abi::GUEST_INVALID => Ok(HostError::GuestInvalid {
            what: label.to_string(),
            message: message.to_string(),
        }),
        abi::GUEST_NOT_DONE => Ok(HostError::GuestKernel {
            operation: label.to_string(),
            message: message.to_string(),
            exception: false,
        }),
        abi::GUEST_EXCEPTION => Ok(HostError::GuestKernel {
            operation: label.to_string(),
            message: message.to_string(),
            exception: true,
        }),
        abi::GUEST_KERNEL => Ok(HostError::GuestKernel {
            operation: label.to_string(),
            message: message.to_string(),
            exception: false,
        }),
        _ => Err(HostError::Protocol("unknown typed error kind")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_typed_invalid_error() {
        let response = abi::typed_error(
            abi::GUEST_INVALID,
            "null shape",
            "invalid input: null shape",
        );
        match decode(&response, "test").unwrap_err() {
            HostError::GuestInvalid { what, message } => {
                assert_eq!(what, "null shape");
                assert_eq!(message, "invalid input: null shape");
            }
            other => panic!("expected a typed invalid error, got {other:?}"),
        }
    }

    #[test]
    fn decodes_not_done_and_exception() {
        let response = abi::typed_error(
            abi::GUEST_NOT_DONE,
            "fillet",
            "OCCT operation `fillet` did not complete",
        );
        match decode(&response, "test").unwrap_err() {
            HostError::GuestKernel {
                operation,
                message,
                exception,
            } => {
                assert_eq!(operation, "fillet");
                assert_eq!(message, "OCCT operation `fillet` did not complete");
                assert!(!exception);
            }
            other => panic!("expected a typed kernel error, got {other:?}"),
        }

        let response = abi::typed_error(abi::GUEST_EXCEPTION, "cut", "StdFail_NotDone");
        match decode(&response, "test").unwrap_err() {
            HostError::GuestKernel { exception, .. } => assert!(exception),
            other => panic!("expected a typed exception, got {other:?}"),
        }
    }

    #[test]
    fn rejects_a_truncated_typed_error() {
        let response = [abi::STATUS_TYPED_ERROR, abi::GUEST_INVALID];
        assert!(matches!(
            decode(&response, "test"),
            Err(HostError::Protocol(_))
        ));

        let response = [abi::STATUS_TYPED_ERROR, abi::GUEST_INVALID, 4, 0];
        assert!(matches!(
            decode(&response, "test"),
            Err(HostError::Protocol(_))
        ));
    }

    #[test]
    fn rejects_an_unknown_typed_kind() {
        let response = abi::typed_error(255, "op", "message");
        assert!(matches!(
            decode(&response, "test"),
            Err(HostError::Protocol(_))
        ));
    }
}
