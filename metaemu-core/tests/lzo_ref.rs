// Compares the Rust LZO1X decoder against a python-lzo reference.
// METAEMU_DUMP=<flash .BIN> METAEMU_REF=<reference core .bin> cargo test -p metaemu-core --test lzo_ref
#[test]
fn lzo_matches_reference() {
    let (Ok(dump), Ok(refp)) = (std::env::var("METAEMU_DUMP"), std::env::var("METAEMU_REF")) else { return; };
    let d = std::fs::read(dump).unwrap();
    let r = std::fs::read(refp).unwrap();
    let mut out = vec![0u8; 0x379D0C];
    let n = metaemu_core::flash::lzo1x_decompress(&d[0x5D750..0x5D750 + 0x1D28BB], &mut out).unwrap();
    assert_eq!(n, r.len());
    assert!(out[..n] == r[..], "decoded bytes differ");
}
