//! Cargo runs every compile through this program (`RUSTC_WRAPPER`). It keeps the checkout's folder
//! out of what rustc's incremental data depends on, so a copy of the data works in another checkout.

use std::{
    env,
    ffi::OsString,
    path::Path,
    process::{Command, ExitCode},
};

/// For the folder rustc runs in. The flag is unstable, so it needs `RUSTC_BOOTSTRAP`. That is set
/// for these compiles alone: a crate or build script that sees it takes the compiler for a nightly.
const REMAP: &str = "-Zremap-cwd-prefix=.";

/// Whether Cargo asks for a compile, by the compiler it names first.
pub fn is_compile(args: &[OsString]) -> bool {
    let name = args.first().and_then(|first| Path::new(first).file_stem());
    name.is_some_and(|name| name == "rustc" || name == "clippy-driver")
}

pub fn compile(args: &[OsString]) -> ExitCode {
    let mut rustc = Command::new(&args[0]);
    let incremental = args.iter().any(|arg| arg.to_string_lossy().starts_with("incremental="));
    match env::current_dir() {
        Ok(folder) if incremental => {
            let mut previous = None;
            for arg in &args[1..] {
                match Path::new(arg).strip_prefix(&folder) {
                    // Debug info records the object files' names, which start with this folder.
                    Ok(inside) if previous == Some("--out-dir") => rustc.arg(inside),
                    _ => rustc.arg(arg),
                };
                previous = arg.to_str();
            }
            rustc.arg(REMAP).env("RUSTC_BOOTSTRAP", "1");
        }
        _ => {
            rustc.args(&args[1..]);
        }
    }
    match rustc.status() {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from),
        Err(error) => {
            eprintln!("could not start {}: {error}", args[0].display());
            ExitCode::FAILURE
        }
    }
}

/// A checkout's compiler.
pub struct Rust {
    /// What `rustc -vV` prints.
    pub version: String,
    /// Whether it takes the flag this wrapper adds.
    pub remaps: bool,
}

/// `None` when rustc does not run, as Cargo then says itself.
pub fn rust(folder: &Path, toolchain: Option<&str>) -> Option<Rust> {
    let ask = |flags: &[&str]| {
        let output = Command::new("rustc")
            .args(toolchain)
            .args(flags)
            .env("RUSTC_BOOTSTRAP", "1")
            .current_dir(folder)
            .output()
            .ok()?;
        output.status.success().then(|| String::from_utf8(output.stdout).ok())?
    };
    Some(Rust {
        version: ask(&["-vV"])?,
        // `-vV` alone takes any flag.
        remaps: ask(&["--print", "sysroot", REMAP]).is_some(),
    })
}
