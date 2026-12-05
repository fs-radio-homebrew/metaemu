// METAEMU_CORES=<dir with NNNN_core*.bin> cargo test -p metaemu-core --test hwdetect_cores -- --nocapture
#[test]
fn hwdetect_cores() {
    let Ok(dir) = std::env::var("METAEMU_CORES") else { return; };
    let mut v: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
    v.sort();
    for p in v {
        let n = p.file_name().unwrap().to_string_lossy().to_string();
        if !n.ends_with(".bin") || !n.contains("core") { continue; }
        let cust = n.get(0..4).map(str::to_string);
        let core = std::fs::read(&p).unwrap();
        let f = metaemu_core::hwdetect::detect(&core, cust.as_deref());
        let names: Vec<_> = f.iter().map(|x| x.0).filter(|x| x.contains("OLED")||x.contains("TFT")||x.contains("LCD")||*x=="CD"||x.starts_with("ETH")).collect();
        let c = metaemu_core::hwdetect::init_sequences(&core).into_iter().find_map(|(_, b)| metaemu_core::hwdetect::classify_init(&b));
        println!("{:<34} {:<40} {:?}\n{:34} ctrl={:?} transport={}", n, metaemu_core::hwdetect::display_type(&f), names, "", c, metaemu_core::hwdetect::display_transport(&f, c.is_some()));
    }
}
