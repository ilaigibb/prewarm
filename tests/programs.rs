//! What `build`, `test` and `check` do with a repository that has settings.

mod common;

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use common::*;

const SETTINGS: &str = r#"
target-dir = "target/dev"
env = ["SAID_*"]
env-files = [".env.local"]
timings = ".data/timings.jsonl"
test-temp = "target/dev/tmp"

[programs]
packages = ["app"]
bins = ["app"]
"#;

fn configured(scratch: &Scratch) -> PathBuf {
    let main = repository(scratch);
    write(main.join("prewarm.toml"), SETTINGS);
    write(main.join(".gitignore"), "target\n.data\n.env.local\n");
    write(
        main.join("app/src/part.rs"),
        "pub fn say() -> &'static str { option_env!(\"SAID_HERE\").unwrap_or(\"part\") }\n",
    );
    commit(&main);
    main
}

/// The folder `prewarm build` printed, and what it compiled.
fn build(checkout: &Path) -> (PathBuf, BTreeSet<String>) {
    let output = program(env!("CARGO_BIN_EXE_prewarm"), checkout).arg("build").output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    let folder = String::from_utf8(output.stdout).unwrap();
    (folder.trim().into(), compiled(&said))
}

#[test]
fn checkouts_with_the_same_inputs_share_one_build() {
    let scratch = Scratch::new();
    let main = configured(&scratch);
    let (folder, compiled) = build(&main);
    assert_eq!(compiled, crates(&["engine", "app"]));
    assert_eq!(runs(folder.join("app")), "app part engine part");
    // Never compiled anything itself.
    let same = worktree(&scratch, &main, "same");
    assert_eq!(build(&same), (folder.clone(), crates(&[])));
    assert!(!same.join("target").exists());
    // A crate that the program does not use. Its manifest counts, as Cargo reads every one.
    write(same.join("other/src/lib.rs"), "// edited");
    assert_eq!(build(&same).0, folder);
    let own = fs::read_to_string(same.join("other/Cargo.toml")).unwrap();
    write(same.join("other/Cargo.toml"), &format!("{own}# edited\n"));
    let key = program(env!("CARGO_BIN_EXE_prewarm"), &same).arg("key").output().unwrap();
    assert!(key.status.success());
    let key = String::from_utf8(key.stdout).unwrap();
    assert!(!key.contains(folder.file_name().unwrap().to_str().unwrap()));
    write(same.join("other/Cargo.toml"), &own);

    // An edit, whether or not it is committed, a new file, and a setting are each another build.
    write(same.join("engine/src/part.rs"), "pub fn say() -> &'static str { \"new\" }\n");
    let (edited, _) = build(&same);
    assert_ne!(edited, folder);
    assert_eq!(runs(edited.join("app")), "app part engine new");
    commit(&same);
    assert_eq!(build(&same), (edited.clone(), crates(&[])));
    write(same.join(".env.local"), "SAID_HERE=set\nOTHER=1\n");
    let (set, _) = build(&same);
    assert_eq!(runs(set.join("app")), "app set engine new");
    write(same.join(".env.local"), "OTHER=2\n");
    assert_eq!(build(&same).0, edited);

    let timings = fs::read_to_string(main.join(".data/timings.jsonl")).unwrap();
    assert_eq!(timings.lines().count(), 3, "{timings}");
    assert!(timings.lines().all(|line| line.contains("\"engine\"") || line.contains("\"app")));
}

#[test]
fn the_cache_keeps_the_newest_programs_and_those_of_the_main_branch() {
    let scratch = Scratch::new();
    let main = configured(&scratch);
    git(&main, "update-ref refs/remotes/origin/main HEAD");
    let (folder, _) = build(&main);
    // What is left when one of several programs ran while its folder was deleted.
    fs::remove_file(folder.join("app").with_extension(std::env::consts::EXE_EXTENSION)).unwrap();
    write(folder.join("running"), "");
    assert_eq!(build(&main).0, folder);
    assert_eq!(runs(folder.join("app")), "app part engine part");
    let cache = folder.parent().unwrap();
    let old = |minutes: u64| SystemTime::now() - Duration::from_secs(minutes * 60);
    let touch = |folder: &Path, at| {
        // Its time says when it was used, so one older than the rest is next to go.
        let file = folder.join("app").with_extension(std::env::consts::EXE_EXTENSION);
        fs::create_dir_all(folder).unwrap();
        if !file.exists() {
            fs::write(file, "").unwrap();
        }
        set_modified(folder, at);
    };
    for (minutes, name) in ["a", "b", "c", "d", "e", "f"].into_iter().enumerate() {
        touch(&cache.join(name), old(minutes as u64 + 1));
    }
    touch(&folder, old(100));
    write(main.join("app/src/part.rs"), "pub fn say() -> &'static str { \"edited\" }\n");
    let (edited, _) = build(&main);
    let mut left: Vec<_> = fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    left.sort();
    let mut expected: Vec<_> =
        ["a", "b", "c", "d", "e"].iter().map(|name| cache.join(name)).collect();
    expected.extend([folder, edited]);
    expected.sort();
    assert_eq!(left, expected);
}

#[test]
fn a_file_the_settings_miss_is_named() {
    let scratch = Scratch::new();
    let main = configured(&scratch);
    write(main.join("shared/said.txt"), "one");
    write(main.join("watched.txt"), "one");
    write(main.join("clippy.toml"), "");
    write(
        main.join("app/src/part.rs"),
        "pub fn say() -> &'static str { include_str!(\"../../shared/said.txt\") }\n",
    );
    write(
        main.join("engine/build.rs"),
        "fn main() {
            for file in [\"watched.txt\", \"clippy.toml\", \"other/Cargo.toml\"] {
                println!(\"cargo::rerun-if-changed=../{file}\")
            }
        }\n",
    );
    commit(&main);
    let warning =
        |said: &str| said.lines().find(|line| line.contains("WARNING")).map(str::to_owned);
    let said = warning(&prewarm(&main, "build").0).expect("a warning");
    assert!(said.ends_with("shared/said.txt, watched.txt"), "{said}");
    write(
        main.join("prewarm.toml"),
        &format!("inputs = [\"shared\", \"watched.txt\"]\n{SETTINGS}"),
    );
    assert_eq!(warning(&prewarm(&main, "build").0), None);
}

#[test]
fn tests_share_the_programs_crates_and_run_once_per_set_of_inputs() {
    let scratch = Scratch::new();
    let main = configured(&scratch);
    write(
        main.join("engine/src/lib.rs"),
        "mod part;\npub fn say() -> String { format!(\"engine {}\", part::say()) }\n#[test]\nfn says() { assert_eq!(say(), \"engine part\") }\n",
    );
    commit(&main);
    prewarm(&main, "build");
    // Its library with tests on, and nothing the programs compiled.
    assert_eq!(prewarm(&main, "test engine").1, crates(&["engine"]));
    assert_eq!(prewarm(&main, "test engine").1, crates(&[]));
    assert!(prewarm(&main, "test engine").0.contains("already passed"));
    assert_eq!(prewarm(&main, "build").1, crates(&[]));

    write(main.join("engine/src/part.rs"), "pub fn say() -> &'static str { \"wrong\" }\n");
    for _ in 0..2 {
        let output =
            program(env!("CARGO_BIN_EXE_prewarm"), &main).args(["test", "engine"]).output();
        assert!(!output.unwrap().status.success(), "a failed run counted as passed");
    }
    write(main.join("engine/src/part.rs"), "pub fn say() -> &'static str { \"part\" }\n");
    assert!(prewarm(&main, "test engine").0.contains("already passed"));
}

#[test]
fn tests_get_an_empty_folder_for_temporary_files() {
    let scratch = Scratch::new();
    let main = configured(&scratch);
    let temp = main.join("target/dev/tmp");
    write(
        main.join("engine/src/lib.rs"),
        "#[test]\nfn uses_it() { let folder = std::env::temp_dir(); assert!(folder.ends_with(\"dev/tmp\")); std::fs::File::create_new(folder.join(\"left\")).unwrap(); }\npub fn say() -> u8 { 1 }\n",
    );
    write(temp.join("left"), "by a run that was killed");
    prewarm(&main, "test engine");
    assert!(!temp.exists());

    // A pass counts wherever the files would go, however many compile at once.
    let again = program(env!("CARGO_BIN_EXE_prewarm"), &main)
        .args(["test", "engine"])
        .envs([("TMP", "elsewhere"), ("TEMP", "elsewhere"), ("CARGO_BUILD_JOBS", "1")])
        .output();
    assert!(String::from_utf8_lossy(&again.unwrap().stderr).contains("already passed"));
}

#[test]
fn check_and_clippy_cover_tests() {
    let scratch = Scratch::new();
    let main = configured(&scratch);
    prewarm(&main, "check other");
    prewarm(&main, "clippy");
    write(main.join("other/src/lib.rs"), "#[test]\nfn wrong() { let _: u8 = \"\"; }\n");
    for command in
        [&["check", "other"][..], &["clippy", "other"], &["clippy"], &["check", "nobody"]]
    {
        let output = program(env!("CARGO_BIN_EXE_prewarm"), &main).args(command).output().unwrap();
        assert!(!output.status.success(), "{command:?}");
    }
    prewarm(&main, "check");
}
