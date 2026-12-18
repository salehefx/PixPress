//! Embeds the PixPress icon and version metadata into the Windows executable.
//!
//! MSVC builds use `embed-resource` to locate and run `rc.exe`.
//! Minimal rustup GNU toolchains ship `windres` without a C preprocessor, so for
//! GNU targets we compile a tiny pass-through preprocessor with rustc and feed
//! it to windres.

use std::path::{Path, PathBuf};
use std::process::Command;

const PREPROCESSOR: &str = r#"
use std::io::{Read, Write};

fn copy(path: &str) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return false;
    }
    std::io::stdout().write_all(&buf).is_ok()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for arg in &args {
        if copy(arg) {
            return;
        }
    }
    for arg in &args {
        if copy(&format!("assets/{arg}")) {
            return;
        }
    }
    eprintln!("pixpress resource preprocessor: no readable input in {args:?}");
}
"#;

fn main() {
    println!("cargo:rerun-if-changed=assets/pixpress.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        use embed_resource::CompilationResult;
        match embed_resource::compile("assets/pixpress.rc", embed_resource::NONE) {
            CompilationResult::Ok | CompilationResult::NotWindows => {}
            CompilationResult::NotAttempted(reason) => println!(
                "cargo:warning=could not find rc.exe ({reason}); building without an embedded icon"
            ),
            CompilationResult::Failed(reason) => println!(
                "cargo:warning=rc.exe failed ({reason}); building without an embedded icon"
            ),
        }
        return;
    }

    let Some(windres) = find_windres() else {
        println!("cargo:warning=windres not found; building without an embedded icon");
        return;
    };

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let Some(preprocessor) = build_preprocessor(&out_dir) else {
        println!("cargo:warning=could not build the resource preprocessor; skipping the icon");
        return;
    };

    let resource = out_dir.join("pixpress-res.o");
    let output = Command::new(&windres)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg(format!("--preprocessor={}", preprocessor.display()))
        .args(["-O", "coff", "-o"])
        .arg(&resource)
        .arg("assets/pixpress.rc")
        .output();

    match output {
        Ok(output) if output.status.success() && resource.exists() => {
            println!("cargo:rustc-link-arg-bins={}", resource.display());
        }
        Ok(output) => println!(
            "cargo:warning=windres failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(err) => println!("cargo:warning=could not run windres: {err}"),
    }
}

fn build_preprocessor(out_dir: &Path) -> Option<PathBuf> {
    let rustc = std::env::var_os("RUSTC")?;
    let source = out_dir.join("pixpress-rcpp.rs");
    let binary = out_dir.join("pixpress-rcpp.exe");
    std::fs::write(&source, PREPROCESSOR).ok()?;

    let status = Command::new(rustc)
        .args(["-O", "--edition=2021", "-o"])
        .arg(&binary)
        .arg(&source)
        .status()
        .ok()?;
    status.success().then_some(binary)
}

fn find_windres() -> Option<PathBuf> {
    if works("windres") {
        return Some(PathBuf::from("windres"));
    }

    // Minimal toolchains keep windres next to rustc's linker shims.
    let rustc = std::env::var_os("RUSTC")?;
    let output = Command::new(rustc)
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sysroot = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let target = std::env::var("TARGET").ok()?;
    let candidate = PathBuf::from(sysroot)
        .join("lib")
        .join("rustlib")
        .join(target)
        .join("bin")
        .join("self-contained")
        .join("windres.exe");
    (candidate.exists() && works(&candidate)).then_some(candidate)
}

fn works(program: impl AsRef<std::ffi::OsStr>) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}
