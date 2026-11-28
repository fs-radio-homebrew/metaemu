// Checks the decoder's template choice against binutils objdump mnemonics.
// METAEMU_OD=<file with "hexword mnemonic" lines> cargo test -p metaemu-core --test decode_oracle
#[test]
fn decoder_matches_objdump() {
    let Ok(p) = std::env::var("METAEMU_OD") else { return; };
    let txt = std::fs::read_to_string(p).unwrap();
    let mut cache = metaemu_core::isa::DecodeCache::default();
    let (mut n, mut bad) = (0usize, 0usize);
    for line in txt.lines() {
        let mut it = line.split_whitespace();
        let (Some(h), Some(m)) = (it.next(), it.next()) else { continue };
        let Ok(w) = u32::from_str_radix(h, 16) else { continue };
        n += 1;
        let got = cache.get(w).map(|t| t.name).unwrap_or("?");
        if got != m && !(m == "0x" || m.starts_with('.')) {
            if bad < 20 { eprintln!("{:08x}: ours={} objdump={}", w, got, m); }
            bad += 1;
        }
    }
    eprintln!("checked {} words, {} mismatches", n, bad);
    assert_eq!(bad, 0);
}
