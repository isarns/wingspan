//! Compiles `assets/wingspan.rc` into wingspan.exe: its icon, its version
//! information (from the version in Cargo.toml) and its manifest.
//!
//! On Windows the resource compiler is the Windows SDK's `rc.exe`; when
//! cross-compiling it is `llvm-rc` from the PATH (see `embed-resource`).
//! Only a build on Windows insists on it. Elsewhere, without `llvm-rc` (as
//! for Clippy on a Linux runner, which links nothing), the exe is built
//! without resources and a warning says so.

use std::env;
use std::fs;
use std::path::Path;

const SCRIPT: &str = "assets/wingspan.rc";

fn main() {
    for input in [SCRIPT, "assets/wingspan.ico", "assets/wingspan.manifest"] {
        println!("cargo:rerun-if-changed={input}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    write_header();
    match embed_resource::compile(SCRIPT, embed_resource::NONE) {
        embed_resource::CompilationResult::Ok | embed_resource::CompilationResult::NotWindows => {}
        embed_resource::CompilationResult::NotAttempted(why)
            if !env::var("HOST").is_ok_and(|host| host.contains("windows")) =>
        {
            println!(
                "cargo:warning=no resource compiler ({why}): wingspan.exe is built without its icon, version information and manifest"
            );
        }
        failed => panic!("compile {SCRIPT}: {failed}"),
    }
}

/// Writes `wingspan-resources.h` into OUT_DIR (on the resource compiler's
/// include path): the version, and the full paths of the files the script
/// names, so they are found whatever the compiler's working folder.
fn write_header() {
    let var = |name: &str| env::var(name).unwrap_or_else(|e| panic!("{name}: {e}"));
    let assets = Path::new(&var("CARGO_MANIFEST_DIR")).join("assets");
    // A string in a resource script takes `\\` for a backslash.
    let quoted = |file: &str| {
        let path = assets.join(file).display().to_string();
        format!("\"{}\"", path.replace('\\', "\\\\"))
    };
    let header = format!(
        "#define WINGSPAN_VERSION {},{},{},0\n\
         #define WINGSPAN_VERSION_TEXT \"{}\"\n\
         #define WINGSPAN_ICON {}\n\
         #define WINGSPAN_MANIFEST {}\n",
        var("CARGO_PKG_VERSION_MAJOR"),
        var("CARGO_PKG_VERSION_MINOR"),
        var("CARGO_PKG_VERSION_PATCH"),
        var("CARGO_PKG_VERSION"),
        quoted("wingspan.ico"),
        quoted("wingspan.manifest"),
    );
    let out = Path::new(&var("OUT_DIR")).join("wingspan-resources.h");
    fs::write(&out, header).unwrap_or_else(|e| panic!("write {}: {e}", out.display()));
}
