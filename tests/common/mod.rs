//! Small repositories, and prewarm run in them as a person would.
#![allow(dead_code, reason = "each test file uses some")]

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// A folder for one test, removed when it passes.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{}-{count}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    pub fn folder(&self, name: &str) -> PathBuf {
        // Through its parts, so a nested name is written the way Windows prints it.
        self.0.join(name).components().collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !thread::panicking() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

pub fn write(file: PathBuf, content: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

pub fn git(folder: &Path, args: &str) {
    let settings =
        "-c user.name=a -c user.email=a@a -c protocol.file.allow=always -c core.autocrlf=false";
    let status = Command::new("git")
        .args(settings.split(' '))
        .args(args.split(' '))
        .current_dir(folder)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    assert!(status.unwrap().success(), "git {args}");
}

/// A program as a person's shell runs it, without what the `cargo test` around this one set.
pub fn program(name: &str, folder: &Path) -> Command {
    let mut command = Command::new(name);
    command.current_dir(folder).env_remove("CI").stdin(Stdio::null());
    for name in [
        "CARGO_TARGET_DIR",
        "RUSTC_WRAPPER",
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "PREWARM_GATE",
    ] {
        command.env_remove(name);
    }
    command
}

/// Runs prewarm, and returns what it said and the crates it compiled.
pub fn prewarm(folder: &Path, args: &str) -> (String, BTreeSet<String>) {
    let output =
        program(env!("CARGO_BIN_EXE_prewarm"), folder).args(args.split(' ')).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "prewarm {args}: {said}");
    let compiled = compiled(&said);
    (said, compiled)
}

pub fn until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(120), "still waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The crates that Cargo said it compiled or checked.
pub fn compiled(said: &str) -> BTreeSet<String> {
    said.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let line =
                line.strip_prefix("Compiling ").or_else(|| line.strip_prefix("Checking "))?;
            Some(line.split(' ').next()?.to_owned())
        })
        .collect()
}

/// Of a folder too, which Windows opens only when asked for one.
pub fn set_modified(path: &Path, at: SystemTime) {
    let mut options = fs::OpenOptions::new();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(options.write(true), 0x0200_0000);
    #[cfg(not(windows))]
    options.read(true);
    options.open(path).unwrap().set_modified(at).unwrap();
}

pub fn crates(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(ToString::to_string).collect()
}

pub fn runs(program: PathBuf) -> String {
    let program = program.with_extension(std::env::consts::EXE_EXTENSION);
    String::from_utf8(Command::new(program).output().unwrap().stdout).unwrap().trim().to_owned()
}

pub fn manifest(name: &str, more: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n{more}")
}

/// A repository whose `app` prints what `engine` says, with a crate that neither uses.
pub fn repository(scratch: &Scratch) -> PathBuf {
    let main = scratch.folder("main");
    write(
        main.join("Cargo.toml"),
        "[workspace]\nmembers = [\"engine\", \"app\", \"other\"]\nresolver = \"3\"\n",
    );
    write(main.join(".gitignore"), "target\n");
    write(main.join("engine/Cargo.toml"), &manifest("engine", ""));
    write(
        main.join("engine/src/lib.rs"),
        "mod part;\npub fn say() -> String { format!(\"engine {}\", part::say()) }\n",
    );
    write(main.join("engine/src/part.rs"), "pub fn say() -> &'static str { \"part\" }\n");
    write(
        main.join("app/Cargo.toml"),
        &manifest("app", "[dependencies]\nengine = { path = \"../engine\" }\n"),
    );
    write(
        main.join("app/src/main.rs"),
        "mod part;\nfn main() { println!(\"app {} {}\", part::say(), engine::say()) }\n",
    );
    write(
        main.join("app/src/part.rs"),
        "#[inline(never)]\npub fn say() -> String { format!(\"part\") }\n",
    );
    write(main.join("other/Cargo.toml"), &manifest("other", ""));
    write(main.join("other/src/lib.rs"), "");
    commit(&main);
    main
}

pub fn commit(main: &Path) {
    let lockfile = program("cargo", main)
        .args(["generate-lockfile", "--offline"])
        .stderr(Stdio::null())
        .status();
    assert!(lockfile.unwrap().success());
    if !main.join(".git").exists() {
        git(main, "init -q -b main");
    }
    git(main, "add .");
    git(main, "commit -q -m a");
}

pub fn worktree(scratch: &Scratch, main: &Path, name: &str) -> PathBuf {
    let folder = scratch.folder(name);
    git(main, &format!("worktree add -q --detach {}", folder.display()));
    folder
}
