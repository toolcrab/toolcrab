//! Builds the vendored omnivoice.cpp (`vendor/omnivoice.cpp`) and its ggml as static libraries,
//! with Metal and the Metal shader source embedded, plus the C++ shim (`src/shim.cpp`). macOS
//! only; on other systems it does nothing and the binary is a stub.

use std::path::{Path, PathBuf};

/// The upstream commit the vendored tree comes from; shown by `ov_version()`.
const ENGINE_VERSION: &str = "a650381 (2026-11-17)";

const LIBS: [&str; 6] = [
    "omnivoice-core",
    "ggml",
    "ggml-base",
    "ggml-cpu",
    "ggml-metal",
    "ggml-blas",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let engine = manifest.join("../../vendor/omnivoice.cpp");
    println!("cargo:rerun-if-changed={}", engine.display());

    // GGML_MAX_NAME=128 comes from the engine's own CMakeLists for the engine and its ggml.
    let dst = cmake::Config::new(&engine)
        .profile("Release")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("GGML_NATIVE", "OFF")
        .define("GGML_METAL", "ON")
        .define("GGML_METAL_EMBED_LIBRARY", "ON")
        .define("GGML_BLAS", "ON")
        .define("GGML_OPENMP", "OFF")
        .define("OMNIVOICE_BUILD_TOOLS", "OFF")
        .define("OMNIVOICE_VERSION", ENGINE_VERSION)
        .build_target("omnivoice-core")
        .build();

    let build = dst.join("build");
    for lib in LIBS {
        let dir = find_lib(&build, &format!("lib{lib}.a"))
            .unwrap_or_else(|| panic!("lib{lib}.a not found under {}", build.display()));
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static={lib}");
    }

    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .file(manifest.join("src/shim.cpp"))
        .include(engine.join("src"))
        .define("OMNIVOICE_STATIC", None)
        .flag("-Wno-unused-function")
        .compile("toolcrab_tts_shim");

    for framework in ["Foundation", "Metal", "MetalKit", "Accelerate"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=c++");
}

/// The directory under `dir` that holds `name`.
fn find_lib(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_lib(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            return Some(dir.to_path_buf());
        }
    }
    None
}
