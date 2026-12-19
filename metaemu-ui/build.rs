// build.rs for metaemu-ui - sets up SDL3 library paths for Windows cross-compilation

/// Hash of a config file, line endings normalised (CRLF checkouts match).
fn cfg_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data.iter().filter(|&&b| b != b'\r') { h = (h ^ b as u64).wrapping_mul(0x100000001b3); }
    h
}

/// Embed the hashes of config/*.yaml so the UI can warn when it runs with a
/// different (stale) config directory than the one it was built with.
fn embed_config_hashes() {
    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..").join("config");
    let mut v: Vec<(String, u64)> = std::fs::read_dir(&dir).into_iter().flatten().flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "yaml"))
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), cfg_hash(&std::fs::read(e.path()).ok()?))))
        .collect();
    v.sort();
    let body: String = v.iter().map(|(n, h)| format!("    ({:?}, {:#x}),\n", n, h)).collect();
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("config_hashes.rs");
    std::fs::write(out, format!("pub const CONFIG_HASHES: &[(&str, u64)] = &[\n{}];\n", body)).unwrap();
    println!("cargo:rerun-if-changed=../config");
    println!("cargo:rerun-if-changed=build.rs");
}

fn main() {
    embed_config_hashes();
    let target = std::env::var("TARGET").unwrap_or_default();
    let profile = std::env::var("PROFILE").unwrap_or_default();

    // Only apply for Windows targets
    if target.contains("windows") {
        let sdl3_lib_dir = "/home/eddi/Technisat DigitRadio 580/metaemu/deps/sdl3-windows/lib";

        // Add library search path
        println!("cargo:rustc-link-search=native={}", sdl3_lib_dir);

        // Link SDL3 and SDL3_image
        println!("cargo:rustc-link-lib=dylib=SDL3");
        println!("cargo:rustc-link-lib=dylib=SDL3_image");

        // Also add the standard Windows libraries that SDL3 needs
        println!("cargo:rustc-link-lib=dylib=kernel32");
        println!("cargo:rustc-link-lib=dylib=user32");
        println!("cargo:rustc-link-lib=dylib=gdi32");
        println!("cargo:rustc-link-lib=dylib=winmm");
        println!("cargo:rustc-link-lib=dylib=imm32");
        println!("cargo:rustc-link-lib=dylib=ole32");
        println!("cargo:rustc-link-lib=dylib=oleaut32");
        println!("cargo:rustc-link-lib=dylib=version");
        println!("cargo:rustc-link-lib=dylib=uuid");
        println!("cargo:rustc-link-lib=dylib=advapi32");
        println!("cargo:rustc-link-lib=dylib=setupapi");
        println!("cargo:rustc-link-lib=dylib=shell32");
        println!("cargo:rustc-link-lib=dylib=dinput8");
        println!("cargo:rustc-link-lib=dylib=mingwex");
        println!("cargo:rustc-link-lib=dylib=mingw32");
        println!("cargo:rustc-link-lib=dylib=msvcrt");

        println!("cargo:rerun-if-changed=build.rs");
    }
}
