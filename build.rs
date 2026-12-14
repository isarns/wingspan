//! Compiles `assets/wingspan.rc` in; off Windows without `llvm-rc` the exe gets no resources.

use std::env;
use std::fs;
use std::path::Path;

const SCRIPT: &str = "assets/wingspan.rc";

fn main() {
    for input in [
        SCRIPT,
        "assets/wingspan.ico",
        "assets/wingspan-paused.ico",
        "assets/wingspan-problem.ico",
        "assets/wingspan-update.ico",
        "assets/wingspan.manifest",
    ] {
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

/// Cargo.toml's, or a test build's `WINGSPAN_TEST_VERSION` (`X.Y.Z[-rc.N]`, else the build fails).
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

/// Into OUT_DIR, with full paths, so the resource compiler finds the files from any folder.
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
         #define WINGSPAN_ICON_PAUSED {}\n\
         #define WINGSPAN_ICON_PROBLEM {}\n\
         #define WINGSPAN_ICON_UPDATE {}\n\
         #define WINGSPAN_MANIFEST {}\n",
        major,
        minor,
        patch,
        version,
        quoted("wingspan.ico"),
        quoted("wingspan-paused.ico"),
        quoted("wingspan-problem.ico"),
        quoted("wingspan-update.ico"),
        quoted("wingspan.manifest"),
    );
    let out = Path::new(&var("OUT_DIR")).join("wingspan-resources.h");
    fs::write(&out, header).unwrap_or_else(|e| panic!("write {}: {e}", out.display()));
}
