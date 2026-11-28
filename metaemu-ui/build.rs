// build.rs for metaemu-ui - sets up SDL3 library paths for Windows cross-compilation

fn main() {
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
