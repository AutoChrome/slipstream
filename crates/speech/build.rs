//! Compiles the speech recognition with the same C++ compiler that links Rust.

use std::path::Path;

const VERSION: &str = "\"1.8.3\"";
const GGML_VERSION: &str = "\"0.9.5\"";

fn main() {
    println!("cargo:rerun-if-changed=src/shim.cpp");
    println!("cargo:rerun-if-changed=whisper.cpp");
    let ggml = Path::new("whisper.cpp/ggml/src");
    let cpu = ggml.join("ggml-cpu");
    let common = [
        "ggml.c",
        "ggml-alloc.c",
        "ggml-quants.c",
        "ggml.cpp",
        "ggml-backend.cpp",
        "ggml-backend-reg.cpp",
        "ggml-threading.cpp",
        "gguf.cpp",
    ];
    let fast = [
        "ggml-cpu.c",
        "quants.c",
        "arch/x86/quants.c",
        "ggml-cpu.cpp",
        "binary-ops.cpp",
        "ops.cpp",
        "traits.cpp",
        "unary-ops.cpp",
        "vec.cpp",
        "llamafile/sgemm.cpp",
    ];
    let split = |names: &[&str], folder: &Path, end: &str| -> Vec<_> {
        let names = names.iter().filter(|n| n.ends_with(end));
        names.map(|n| folder.join(n)).collect()
    };
    // The linker looks in this order, so what is used by others comes last.
    let own = ["src/shim.cpp".into(), "whisper.cpp/src/whisper.cpp".into()];
    build(true, false, &own, "whisper");
    build(true, true, &split(&fast, &cpu, ".cpp"), "ggml_fast");
    build(false, true, &split(&fast, &cpu, ".c"), "ggml_fast_c");
    build(true, false, &split(&common, ggml, ".cpp"), "ggml");
    build(false, false, &split(&common, ggml, ".c"), "ggml_c");
    println!("cargo:rustc-link-lib=advapi32");
}

/// `is_fast` allows AVX2, which `lib.rs` checks for before anything is called.
fn build(is_cpp: bool, is_fast: bool, files: &[std::path::PathBuf], name: &str) {
    let mut build = cc::Build::new();
    build
        .cpp(is_cpp)
        .files(files)
        .includes([
            "whisper.cpp/include",
            "whisper.cpp/src",
            "whisper.cpp/ggml/include",
            "whisper.cpp/ggml/src",
            "whisper.cpp/ggml/src/ggml-cpu",
        ])
        .define("WHISPER_VERSION", VERSION)
        .define("GGML_VERSION", GGML_VERSION)
        .define("GGML_COMMIT", "\"unknown\"")
        .define("GGML_SCHED_MAX_COPIES", "1")
        .define("GGML_USE_CPU", None)
        .define("GGML_USE_LLAMAFILE", None)
        .define("_CRT_SECURE_NO_WARNINGS", None)
        .define("NOMINMAX", None)
        .define("NDEBUG", None)
        // Far too slow otherwise, also for tests.
        .opt_level(2)
        .debug(false)
        .warnings(false)
        .flag("/utf-8")
        .flag(if is_cpp { "/std:c++17" } else { "/std:c11" });
    // Messages about errors in headers would otherwise contain the full path, and
    // with it the name of whoever built the program.
    let here = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    build.flag(format!("/d1trimfile:{here}\\"));
    if is_cpp {
        build.flag("/EHsc");
    }
    if is_fast {
        build.flag("/arch:AVX2");
        for name in [
            "GGML_AVX2",
            "GGML_FMA",
            "GGML_F16C",
            "GGML_BMI2",
            "__BMI2__",
        ] {
            build.define(name, None);
        }
    }
    build.compile(name);
}
