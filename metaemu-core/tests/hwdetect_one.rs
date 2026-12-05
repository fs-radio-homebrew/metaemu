// METAEMU_CORE=<core.bin> [METAEMU_CUST=NNNN] cargo test -p metaemu-core --test hwdetect_one -- --nocapture
#[test]
fn hwdetect_one() {
    let Ok(p) = std::env::var("METAEMU_CORE") else { return; };
    let cust = std::env::var("METAEMU_CUST").ok();
    metaemu_core::hwdetect::report(&std::fs::read(p).unwrap(), cust.as_deref());
}
