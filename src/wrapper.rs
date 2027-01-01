//! Cargo runs every compile through this program (`RUSTC_WRAPPER`). It keeps the checkout's folder
//! out of what rustc's incremental data depends on, so a copy of the data works in another checkout.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs, io,
    path::Path,
    process::{Command, ExitCode, Stdio},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

use crate::{
    checkout::{Checkout, path},
    gate,
};

/// For the folder rustc runs in. The flag is unstable, so it needs `RUSTC_BOOTSTRAP`. That is set
/// for these compiles alone: a crate or build script that sees it takes the compiler for a nightly.
const REMAP: &str = "-Zremap-cwd-prefix=.";

/// Holds the `rustc` setting, as JSON.
pub const ARGS: &str = "PREWARM_RUSTC_ARGS";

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
            let mut name = None;
            for arg in &args[1..] {
                match Path::new(arg).strip_prefix(&folder) {
                    // Debug info records the object files' names, which start with this folder.
                    Ok(inside) if previous == Some("--out-dir") => rustc.arg(inside),
                    _ => rustc.arg(arg),
                };
                if previous == Some("--crate-name") {
                    name = arg.to_str();
                }
                previous = arg.to_str();
            }
            rustc.arg(REMAP).args(more_args(name)).env("RUSTC_BOOTSTRAP", "1");
        }
        _ => {
            rustc.args(&args[1..]);
        }
    }
    let names: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into()).collect();
    let _turn = gate::turn(&names, &mut rustc);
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

/// What `prewarm.toml` adds for this crate.
fn more_args(name: Option<&str>) -> Vec<String> {
    let more = env::var(ARGS).ok();
    let more = more.and_then(|more| serde_json::from_str::<BTreeMap<String, _>>(&more).ok());
    name.and_then(|name| more?.remove(name)).unwrap_or_default()
}

/// A checkout's compiler.
#[derive(Serialize, Deserialize)]
pub struct Rust {
    /// What `rustc -vV` prints.
    pub version: String,
    /// Whether it takes the flag this wrapper adds.
    pub remaps: bool,
    /// Whether a copy of its incremental data works in another folder.
    pub moves_incremental: bool,
}

/// `None` when rustc does not run, as Cargo then says itself. It asks each compiler once and keeps
/// the answers in the main checkout: rustc takes over a second to start on a busy computer.
pub fn rust(checkout: &Checkout, toolchain: Option<&str>) -> Option<Rust> {
    let folder = &checkout.root;
    let ask = |program: &str, flags: &[&str]| {
        let mut command = Command::new(program);
        let output = command
            .args(flags)
            .env("RUSTC_BOOTSTRAP", "1")
            .current_dir(folder)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        output.status.success().then(|| String::from_utf8(output.stdout).ok())?
    };
    let chosen = toolchain.map(|toolchain| ["--toolchain", &toolchain[1..]]);
    let which =
        [&["which", "rustc"][..], chosen.as_ref().map_or(&[], |chosen| &chosen[..])].concat();
    // Nothing to remember it by without rustup.
    let compiler = ask("rustup", &which).map(|path| path.trim().to_owned());
    let id = compiler.as_ref().and_then(|path| {
        let about = fs::metadata(path).ok()?;
        let at = about.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(format!("{path} {} {}", about.len(), at.as_nanos()))
    });
    let file = path(&checkout.main, &checkout.config.target_dir).join("prewarm-rust.json");
    let mut known: BTreeMap<String, Rust> = fs::read(&file)
        .ok()
        .and_then(|known| serde_json::from_slice(&known).ok())
        .unwrap_or_default();
    if let Some(rust) = id.as_ref().and_then(|id| known.remove(id)) {
        return Some(rust);
    }
    let rustc = compiler.as_deref().unwrap_or("rustc");
    let version = ask(rustc, &["-vV"])?;
    // `-vV` alone takes any flag.
    let remaps = ask(rustc, &["--print", "sysroot", REMAP]).is_some();
    let scratch = checkout.target_dir().join(format!("prewarm-probe-{}", std::process::id()));
    let rust =
        Rust { moves_incremental: remaps && moves_incremental(rustc, &scratch), remaps, version };
    if let Some(id) = id {
        known.insert(id.clone(), rust);
        let write = || -> io::Result<()> {
            fs::create_dir_all(file.parent().unwrap_or(folder))?;
            // Whole or not at all, as another checkout may read it now.
            let partial = file.with_extension(std::process::id().to_string());
            fs::write(&partial, serde_json::to_vec(&known)?)?;
            fs::rename(partial, &file)
        };
        // Asked again next time.
        let _ = write();
        return known.remove(&id);
    }
    Some(rust)
}

/// Whether a copy of rustc's incremental data works in another folder. Some versions take the flag
/// and still ignore the copy, so this compiles an empty crate in two folders to find out.
fn moves_incremental(rustc: &str, scratch: &Path) -> bool {
    let compile = |folder: &str| -> io::Result<String> {
        let folder = scratch.join(folder);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("empty.rs"), "")?;
        let output = Command::new(rustc)
            .args(["empty.rs", "--crate-type=lib", "--emit=metadata", "-Zincremental-info", REMAP])
            .arg(format!("-Cincremental={}", scratch.join("data").display()))
            .env("RUSTC_BOOTSTRAP", "1")
            .current_dir(&folder)
            .output()?;
        Ok(String::from_utf8_lossy(&output.stderr).into_owned())
    };
    let moves = compile("one")
        .and_then(|_| compile("two"))
        .is_ok_and(|said| !said.contains("ignoring cache"));
    let _ = fs::remove_dir_all(scratch);
    moves
}
