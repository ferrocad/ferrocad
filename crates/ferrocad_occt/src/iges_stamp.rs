// wasm-audit: native-only — the caller is `cfg(not(target_arch = "wasm32"))`;
// wasm has no wall clock and cannot import IGES.
//! Native-only wall-clock stamp for the IGES temporary file name.

/// A nanosecond stamp that keeps the temporary file name unique per call.
pub(crate) fn stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
}
