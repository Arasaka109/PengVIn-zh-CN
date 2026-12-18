//! Compiles Kerosene's C++ (upstream/src), the stand-ins (compat/) and the port's start
//! (port/) into one archive, linked whole into the cdylib only: the unit tests of the Rust
//! half never run Kerosene's static constructors.
use std::path::{Path, PathBuf};

fn sources(dir: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{dir}: {e}"))
        .map(|entry| entry.expect("a readable folder").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "cpp"))
        .collect();
    files.sort();
    files
}

/// The flags the port was tested with in the title, whatever the profile.
fn build(root: &Path) -> cc::Build {
    let mut b = cc::Build::new();
    b.cpp(true)
        .std("c++17")
        .opt_level(2)
        .debug(false)
        .cargo_metadata(false)
        .include("compat/include")
        .include("upstream/sdk/vicehook/inc")
        .include("upstream/src")
        .define("PENGVIN_NATIVE", "1")
        .flag("-g1")
        .flag("-fno-omit-frame-pointer")
        // A GNU unique symbol would pin the library and share statics with other mods.
        .flag("-fno-gnu-unique")
        // Kerosene calls the title's Win64 functions through __fastcall pointers.
        .flag("-maccumulate-outgoing-args")
        .flag(format!("-ffile-prefix-map={}=.", root.display()));
    b
}

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest folder"));
    for dir in ["upstream/src", "upstream/include", "upstream/sdk", "compat", "port"] {
        println!("cargo::rerun-if-changed={dir}");
    }
    for var in ["CXX", "CXXFLAGS"] {
        println!("cargo::rerun-if-env-changed={var}");
    }
    // The flags are GCC's, as in the runtime the port comes from.
    let compiler = build(&root).get_compiler();
    assert!(compiler.is_like_gnu(), "Kerosene builds with GCC: set CXX to g++ ({} is not GCC)", compiler.path().display());
    // Third-party code: its warnings are upstream's to fix.
    let kerosene = build(&root).warnings(false).flag("-w").files(sources("upstream/src")).compile_intermediates();
    build(&root)
        .flag("-Wno-unused-parameter")
        .flag("-Wno-missing-field-initializers")
        .flag("-Wno-class-memaccess")
        .files(sources("compat"))
        .files(sources("port"))
        .objects(kerosene)
        .compile("kerosene_cpp");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let archive = out.join("libkerosene_cpp.a");
    for arg in [
        "-Wl,--whole-archive".to_owned(),
        archive.display().to_string(),
        "-Wl,--no-whole-archive".to_owned(),
        "-lstdc++".to_owned(),
        // Kerosene's float maths (sincosf, atan2f, fmodf, roundf) is libm's; nothing else on the
        // link line is guaranteed to bring libm in after the archive.
        "-lm".to_owned(),
        // Every symbol resolves inside the library or against libc, libm, libgcc_s and libstdc++.
        "-Wl,-z,defs".to_owned(),
    ] {
        println!("cargo::rustc-cdylib-link-arg={arg}");
    }
}
