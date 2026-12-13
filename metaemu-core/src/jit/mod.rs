//! Block JIT for the META interpreter (Cranelift). Work in progress: see
//! docs/JIT.md. This module only proves the toolchain builds on every host.
#[cfg(feature = "jit")]
pub fn host_isa_name() -> String {
    match cranelift_native::builder() {
        Ok(b) => b.triple().to_string(),
        Err(e) => format!("unsupported: {e}"),
    }
}
