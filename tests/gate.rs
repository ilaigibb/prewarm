//! Huge crates take turns, over every checkout and build that names the same folder.

mod common;

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use common::*;

/// A rustc that writes down when it starts and ends. Huge crates take a while, and `held` ones as
/// long as a test wants.
const RUSTC: &str = r#"
use std::{env, fs::OpenOptions, io::Write, path::Path, process::{Command, exit}, thread::sleep, time::Duration};
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let name = args.iter().skip_while(|arg| *arg != "--crate-name").nth(1).cloned().unwrap_or_default();
    let folder = env::var("SAID").unwrap();
    let say = |what: &str| {
        let mut file = OpenOptions::new().create(true).append(true).open(format!("{folder}/said")).unwrap();
        file.write_all(format!("{what} {name}\n").as_bytes()).unwrap();
    };
    say("start");
    if name.starts_with("held") {
        // Not for ever, when the test failed.
        for _ in 0..3000 {
            if Path::new(&folder).join("go").exists() { break }
            sleep(Duration::from_millis(20));
        }
        say("end");
        return;
    }
    if name.starts_with("huge") { sleep(Duration::from_millis(300)) }
    let code = Command::new(env::var("REAL").unwrap()).args(&args).status().unwrap().code().unwrap();
    say("end");
    exit(code)
}
"#;

struct Gate {
    scratch: Scratch,
    folder: PathBuf,
    rustc: PathBuf,
    /// Windows looks for `rustc` beside the program that starts it first, which is the one above.
    real: PathBuf,
}

impl Gate {
    fn new(content: &str) -> Self {
        let scratch = Scratch::new();
        let folder = scratch.folder("gate");
        write(folder.join("gate.json"), content);
        write(scratch.folder("fake.rs"), RUSTC);
        fs::create_dir_all(scratch.folder("bin")).unwrap();
        let rustc = scratch.folder("bin").join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
        let made =
            Command::new("rustc").arg(scratch.folder("fake.rs")).arg("-o").arg(&rustc).status();
        assert!(made.unwrap().success());
        let sysroot = Command::new("rustc").args(["--print", "sysroot"]).output().unwrap().stdout;
        let real = Path::new(String::from_utf8(sysroot).unwrap().trim()).join("bin/rustc");
        Self { scratch, folder, rustc, real }
    }

    fn start(&self, folder: &Path, args: &[&str]) -> Child {
        program(env!("CARGO_BIN_EXE_prewarm"), folder)
            .args(args)
            .envs([
                ("PREWARM_GATE", &self.folder),
                ("RUSTC", &self.rustc),
                ("REAL", &self.real),
                ("SAID", &self.folder),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// One compile, as Cargo asks prewarm for it.
    fn compile(&self, name: &str) -> Child {
        let rustc = self.rustc.to_str().unwrap();
        self.start(&self.folder, &[rustc, "--crate-name", name, "--emit=dep-info,metadata,link"])
    }

    fn said(&self) -> Vec<String> {
        let said = fs::read_to_string(self.folder.join("said")).unwrap_or_default();
        said.lines().filter(|line| !line.ends_with(" ___")).map(String::from).collect()
    }

    fn says(&self, line: &str) -> bool {
        self.said().iter().any(|said| said == line)
    }

    fn waiting(&self) -> usize {
        let turns = fs::read_dir(self.folder.join("turns")).into_iter().flatten().flatten();
        turns.filter(|file| file.file_name() != "order.lock").count()
    }
}

fn finish(build: Child) -> String {
    let output = build.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{said}");
    said
}

/// `app` uses `small` and three huge crates.
fn project(gate: &Gate) -> PathBuf {
    let main = gate.scratch.folder("main");
    let used = ["huge_a", "huge_b", "huge_c", "small"];
    write(main.join("Cargo.toml"), "[workspace]\nmembers = [\"[ahs]*\"]\nresolver = \"3\"\n");
    write(main.join(".gitignore"), "target\n");
    for name in used {
        write(main.join(name).join("Cargo.toml"), &manifest(name, ""));
        write(main.join(name).join("src/lib.rs"), "");
    }
    let uses = used.map(|name| format!("{name} = {{ path = \"../{name}\" }}\n")).concat();
    write(main.join("app/Cargo.toml"), &manifest("app", &format!("[dependencies]\n{uses}")));
    write(main.join("app/src/main.rs"), "fn main() {}\n");
    commit(&main);
    main
}

/// The most huge crates that compiled at the same time.
fn most_at_once(said: &[String]) -> i32 {
    let mut now = 0;
    let change = |line: &String| match line.split_once(" huge_") {
        Some(("start", _)) => 1,
        Some(_) => -1,
        None => 0,
    };
    let counts = said.iter().map(|line| {
        now += change(line);
        now
    });
    counts.max().unwrap_or(0)
}

#[test]
fn two_checkouts_at_once_compile_as_many_huge_crates_as_fit() {
    for (limit, most) in [(250, 2), (50, 1)] {
        let crates = r#"{ "huge_a": 100, "huge_b": 100, "huge_c": 100 }"#;
        let gate = Gate::new(&format!("{{ \"limit\": {limit}, \"crates\": {crates} }}"));
        let main = project(&gate);
        let tree = worktree(&gate.scratch, &main, "tree");
        // Each has its own output from the start, so neither waits to copy the other's.
        for checkout in [&main, &tree] {
            fs::create_dir_all(checkout.join("target/debug")).unwrap();
        }
        let builds =
            [&main, &tree].map(|checkout| gate.start(checkout, &["cargo", "build", "-j4"]));
        for build in builds {
            finish(build);
        }
        let said = gate.said();
        assert_eq!(said.iter().filter(|line| line.starts_with("end huge_")).count(), 6, "{said:?}");
        assert_eq!(most_at_once(&said), most, "with a limit of {limit}: {said:?}");
        assert_eq!(gate.waiting(), 0);
    }
}

#[test]
fn a_build_goes_on_with_small_crates_while_a_huge_one_waits() {
    let gate = Gate::new(
        r#"{ "limit": 1, "crates": { "held": 1, "huge_a": 1, "huge_b": 1, "huge_c": 1 } }"#,
    );
    let main = project(&gate);
    let held = gate.compile("held");
    until("the one it waits for", || gate.says("start held"));
    // With one job, the first huge crate has the only one.
    let build = gate.start(&main, &["cargo", "build", "-j1"]);
    until("the small crate", || gate.says("end small"));
    until("the huge crates", || gate.waiting() == 4);
    assert_eq!(most_at_once(&gate.said()), 0);
    write(gate.folder.join("go"), "");
    finish(held);
    finish(build);
    assert!(gate.says("end app"));
}

#[test]
fn they_go_in_the_order_they_came_and_a_killed_one_counts_no_more() {
    let gate = Gate::new(
        r#"{ "limit": 2, "crates": { "held": 2, "huge_a": 2, "huge_b check": 2, "huge_c test": 1 } }"#,
    );
    let mut held = gate.compile("held");
    until("the first", || gate.says("start held"));
    // Any other crate passes, and so does one that makes something else than what the file names.
    let mut other = gate.compile("held_back");
    until("the other crate", || gate.says("start held_back"));
    gate.compile("huge_b").wait().unwrap();
    assert!(gate.says("end huge_b"));
    let rustc = gate.rustc.to_str().unwrap();
    let mut waiting = Vec::new();
    for args in [
        ["--crate-name", "huge_a", "--emit=link", "-Vv"],
        ["--crate-name", "huge_b", "--emit=metadata", "-Vv"],
        ["--crate-name", "huge_c", "--emit=link", "--test"],
    ] {
        waiting.push(gate.start(&gate.folder, &[&[rustc], &args[..]].concat()));
        until("its ticket", || gate.waiting() == waiting.len() + 1);
    }
    let before = gate.said().len();
    held.kill().unwrap();
    held.wait().unwrap();
    until("all of them", || gate.said().len() == before + 6);
    for mut compile in waiting {
        compile.wait().unwrap();
    }
    let said = gate.said()[before..].to_vec();
    let order =
        ["start huge_a", "end huge_a", "start huge_b", "end huge_b", "start huge_c", "end huge_c"];
    assert_eq!(said, order);
    write(gate.folder.join("go"), "");
    other.wait().unwrap();
}

#[test]
fn a_build_runs_without_a_gate_that_does_not_work() {
    let gate = Gate::new("{ \"limit\": 1");
    let main = project(&gate);
    let said = finish(gate.start(&main, &["cargo", "build"]));
    assert!(
        said.contains("huge crates don't wait for each other") && gate.says("end app"),
        "{said}"
    );
    // It works, but not its folder of tickets.
    let crates = r#"{ "huge_a": 1, "huge_b": 1, "huge_c": 1 }"#;
    write(gate.folder.join("gate.json"), &format!("{{ \"limit\": 1, \"crates\": {crates} }}"));
    File::create(gate.folder.join("turns")).unwrap();
    fs::remove_dir_all(main.join("target")).unwrap();
    finish(gate.start(&main, &["cargo", "build"]));
    assert_eq!(gate.said().iter().filter(|line| *line == "end app").count(), 2);
}
