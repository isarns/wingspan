//! Compiles `assets/wingspan.rc` into wingspan.exe: its icon, its version
//! information and its manifest.
//!
//! The version is the one in Cargo.toml; a test build (the cargo feature
//! `update-test-key`) reports the one in `WINGSPAN_TEST_VERSION` instead,
//! if that is set, so a "newer" exe can be built for the update tests. The
//! code reads it as `env!("WINGSPAN_VERSION")`, which this script sets, so
//! the log, the tray, the update check and the version information all say
//! the same.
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
    println!("cargo:rerun-if-env-changed=WINGSPAN_TEST_VERSION");
    let version = version();
    println!("cargo:rustc-env=WINGSPAN_VERSION={version}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    write_header(&version);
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

/// The version wingspan reports: Cargo.toml's, or in a test build the one
/// in `WINGSPAN_TEST_VERSION` when that is set (`X.Y.Z` or `X.Y.Z-rc.N`;
/// anything else fails the build).
fn version() -> String {
    let package =
        env::var("CARGO_PKG_VERSION").unwrap_or_else(|e| panic!("CARGO_PKG_VERSION: {e}"));
    if env::var_os("CARGO_FEATURE_UPDATE_TEST_KEY").is_none() {
        return package;
    }
    match env::var("WINGSPAN_TEST_VERSION") {
        Ok(test) if numbers(&test).is_some() => test,
        Ok(test) => panic!("WINGSPAN_TEST_VERSION {test:?} is not X.Y.Z or X.Y.Z-rc.N"),
        Err(_) => package,
    }
}

/// The three numbers of `X.Y.Z` or `X.Y.Z-rc.N`.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    if let Some(pre) = pre {
        pre.strip_prefix("rc.")?.parse::<u32>().ok()?;
    }
    let mut parts = core.split('.').map(|part| part.parse::<u32>().ok());
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(numbers)
}

/// Writes `wingspan-resources.h` into OUT_DIR (on the resource compiler's
/// include path): the version, and the full paths of the files the script
/// names, so they are found whatever the compiler's working folder.
fn write_header(version: &str) {
    let var = |name: &str| env::var(name).unwrap_or_else(|e| panic!("{name}: {e}"));
    let [major, minor, patch] =
        numbers(version).unwrap_or_else(|| panic!("version {version:?} is not X.Y.Z[-rc.N]"));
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
        major,
        minor,
        patch,
        version,
        quoted("wingspan.ico"),
        quoted("wingspan.manifest"),
    );
    let out = Path::new(&var("OUT_DIR")).join("wingspan-resources.h");
    fs::write(&out, header).unwrap_or_else(|e| panic!("write {}: {e}", out.display()));
}
