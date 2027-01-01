//! Real Cargo runs on small crates: what compiles in a new checkout, and what its programs then say.

mod common;

use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::{Duration, Instant, SystemTime},
};

use common::*;

#[test]
fn a_new_checkout_compiles_only_what_it_changed() {
    let scratch = Scratch::new();
    let main = repository(&scratch);
    assert_eq!(prewarm(&main, "cargo build").1, crates(&["engine", "app", "other"]));
    let same = worktree(&scratch, &main, "same");
    assert_eq!(prewarm(&same, "cargo build").1, crates(&[]));
    assert_eq!(runs(same.join("target/debug/app")), "app part engine part");

    let edited = worktree(&scratch, &main, "edited");
    write(edited.join("engine/src/part.rs"), "pub fn say() -> &'static str { \"new\" }\n");
    assert_eq!(prewarm(&edited, "cargo build").1, crates(&["engine", "app"]));
    assert_eq!(runs(edited.join("target/debug/app")), "app part engine new");
    // The checkout it came from still has its own.
    assert_eq!(prewarm(&main, "cargo build").1, crates(&[]));
    assert_eq!(runs(main.join("target/debug/app")), "app part engine part");
}

#[test]
fn a_crate_gets_the_arguments_the_settings_name_for_it() {
    let scratch = Scratch::new();
    let main = repository(&scratch);
    let say = "pub fn say() -> String { format!(\"{}\", cfg!(more)) }\n";
    for part in ["engine/src/part.rs", "app/src/part.rs"] {
        write(main.join(part), say);
    }
    write(main.join("prewarm.toml"), "[rustc]\nengine = [\"--cfg=more\"]\n");
    commit(&main);
    prewarm(&main, "cargo build");
    assert_eq!(runs(main.join("target/debug/app")), "app false engine true");
}

/// Nothing else fails when a new version of Rust stops reusing the data: builds only get slow.
#[test]
fn the_first_edit_reuses_the_parts_of_a_crate_it_left_alone() {
    let version = program("rustc", Path::new(".")).arg("-V").output().unwrap().stdout;
    // It ties the data to its folder, so there is nothing to reuse.
    if version.starts_with(b"rustc 1.95.") {
        return;
    }
    let scratch = Scratch::new();
    let main = repository(&scratch);
    let say = |module: &str| {
        format!("#[inline(never)]\npub fn say() -> String {{ format!(\"{module}\") }}\n")
    };
    let modules = ["part", "b", "c", "d"];
    for module in modules {
        write(main.join(format!("app/src/{module}.rs")), &say(module));
    }
    let used = modules.map(|module| format!("mod {module};\n")).concat();
    let said = modules.map(|module| format!("{module}::say()")).join(", ");
    write(
        main.join("app/src/main.rs"),
        &format!("{used}fn main() {{ println!(\"{{}}\", [{said}].concat()) }}\n"),
    );
    commit(&main);
    prewarm(&main, "cargo build");
    // rustc carries an object file it reuses over with its time.
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let objects = |checkout: &Path| -> Vec<PathBuf> {
        let folders = fs::read_dir(checkout.join("target/debug/incremental")).unwrap();
        let app = folders
            .map(|folder| folder.unwrap().path())
            .filter(|folder| folder.file_name().unwrap().to_string_lossy().starts_with("app-"));
        let mut sessions: Vec<_> = app
            .flat_map(|folder| fs::read_dir(folder).unwrap())
            .map(|session| session.unwrap().path())
            .filter(|session| session.is_dir())
            .collect();
        sessions.sort();
        fs::read_dir(sessions.pop().unwrap())
            .unwrap()
            .map(|file| file.unwrap().path())
            .filter(|file| file.extension().is_some_and(|extension| extension == "o"))
            .collect()
    };
    for object in objects(&main) {
        File::options().write(true).open(object).unwrap().set_modified(old).unwrap();
    }
    let edited = worktree(&scratch, &main, "edited");
    write(edited.join("app/src/part.rs"), &say("new"));
    assert_eq!(prewarm(&edited, "cargo build").1, crates(&["app"]));
    assert_eq!(runs(edited.join("target/debug/app")), "newbcd");
    let reused = |object: &PathBuf| fs::metadata(object).unwrap().modified().unwrap() == old;
    assert!(objects(&edited).iter().any(reused), "rustc compiled every part again");
}

#[test]
fn it_starts_from_the_checkout_that_leaves_the_fewest_crates() {
    let scratch = Scratch::new();
    let main = repository(&scratch);
    // Only the app differs, in more files, and it built before the others.
    let near = worktree(&scratch, &main, "near");
    write(
        near.join("app/src/main.rs"),
        "mod part;\nfn main() { println!(\"near {} {}\", part::say(), engine::say()) }\n",
    );
    write(near.join("app/src/part.rs"), "pub fn say() -> String { String::new() }\n");
    prewarm(&near, "cargo build");
    let far = worktree(&scratch, &main, "far");
    write(far.join("engine/src/part.rs"), "pub fn say() -> &'static str { \"far\" }\n");
    prewarm(&far, "cargo build");
    // Nothing differs, but it compiled one crate only.
    prewarm(&main, "cargo build -p other");
    fs::remove_dir_all(main.join("target")).unwrap();
    assert!(
        program("cargo", &main)
            .args(["build", "-p", "other"])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    );

    let new = worktree(&scratch, &main, "new");
    let (said, compiled) = prewarm(&new, "cargo build");
    assert!(said.contains(&format!("started this build from {}", near.display())), "{said}");
    assert_eq!(compiled, crates(&["app"]));
    assert_eq!(runs(new.join("target/debug/app")), "app part engine part");
}

/// Cargo merges the settings of every folder above a checkout, and flags in one make every crate
/// another build.
#[test]
fn a_checkout_under_other_cargo_settings_comes_last() {
    let scratch = Scratch::new();
    let main = repository(&scratch);
    let flags = "[build]\nrustflags = [\"--cfg\", \"other\"]\n";
    write(scratch.folder("flagged/.cargo/config.toml"), flags);
    let edited = worktree(&scratch, &main, "flagged/edited");
    write(edited.join("app/src/part.rs"), "pub fn say() -> &'static str { \"edited\" }\n");
    prewarm(&edited, "cargo build");
    prewarm(&main, "cargo build");
    // The main checkout has every file the same, but none of its crates fit here.
    let new = worktree(&scratch, &main, "flagged/new");
    let (said, compiled) = prewarm(&new, "cargo build");
    assert!(said.contains(&format!("started this build from {}", edited.display())), "{said}");
    assert_eq!(compiled, crates(&["app"]));
}

/// A submodule has its own copy in each checkout of the parent, which its own Git does not list.
#[test]
fn a_submodule_starts_from_the_parents_other_checkouts() {
    let scratch = Scratch::new();
    let library = repository(&scratch);
    let parent = scratch.folder("parent");
    write(
        parent.join("Cargo.toml"),
        "[workspace]\nmembers = [\"user\"]\nexclude = [\"library\"]\nresolver = \"3\"\n",
    );
    write(
        parent.join("user/Cargo.toml"),
        &manifest("user", "[dependencies]\nengine = { path = \"../library/engine\" }\n"),
    );
    write(parent.join("user/src/main.rs"), "fn main() { println!(\"user {}\", engine::say()) }\n");
    write(parent.join(".gitignore"), "target\n");
    git(&parent, "init -q -b main");
    git(&parent, &format!("submodule add -q {} library", library.display()));
    commit(&parent);
    prewarm(&parent.join("library"), "cargo build");
    prewarm(&parent, "cargo build");

    let other = worktree(&scratch, &parent, "other");
    git(&other, "submodule update -q --init");
    assert_eq!(prewarm(&other.join("library"), "cargo build").1, crates(&[]));
    // The parent compiles the submodule's crate in its own build output.
    write(other.join("library/engine/src/part.rs"), "pub fn say() -> &'static str { \"new\" }\n");
    assert_eq!(prewarm(&other, "cargo build").1, crates(&["engine", "user"]));
    assert_eq!(runs(other.join("target/debug/user")), "user engine new");
    let same = worktree(&scratch, &parent, "same");
    git(&same, "submodule update -q --init");
    assert_eq!(prewarm(&same, "cargo build").1, crates(&[]));
    assert_eq!(runs(same.join("target/debug/user")), "user engine part");
}

/// A build script that writes what it read of a file outside its crate, which an install made in
/// each checkout, into a folder of its own in the build output. A crate compiles such a file in.
#[test]
fn a_file_git_ignores_compiles_again_only_what_read_another_version() {
    let scratch = Scratch::new();
    let main = repository(&scratch);
    write(main.join("prewarm.toml"), "target-dir = \"target/dev\"\ncopy = [\"cache\"]\n");
    write(main.join(".gitignore"), "target\ninstalled\n");
    write(
        main.join("engine/build.rs"),
        r#"
use std::{env, fs, path::PathBuf};
fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).parent().unwrap().to_path_buf();
    let cache = root.join("target/dev/cache");
    fs::create_dir_all(&cache).unwrap();
    // Generated code can be large.
    let requests = format!("{}{}", root.join("engine").display(), "\n".repeat(2 << 20));
    fs::write(cache.join("requests"), requests).unwrap();
    println!("cargo::rerun-if-changed=../installed/said.txt");
    println!("cargo::rustc-env=SAID={}", fs::read_to_string(root.join("installed/said.txt")).unwrap());
}
"#,
    );
    write(main.join("engine/src/part.rs"), "pub fn say() -> &'static str { env!(\"SAID\") }\n");
    write(
        main.join("other/src/lib.rs"),
        "pub const READ: &str = include_str!(\"../../installed/read.txt\");\n",
    );
    commit(&main);
    let install = |checkout: &Path, content: &str| {
        for file in ["said.txt", "read.txt"] {
            write(checkout.join("installed").join(file), content);
        }
    };
    install(&main, "one");
    prewarm(&main, "cargo build");

    let same = worktree(&scratch, &main, "same");
    install(&same, "one");
    assert_eq!(prewarm(&same, "cargo build").1, crates(&[]));
    let requests = fs::read_to_string(same.join("target/dev/cache/requests")).unwrap();
    assert!(requests.starts_with(&*same.to_string_lossy()), "{}", requests.trim());
    let differs = worktree(&scratch, &main, "differs");
    install(&differs, "two");
    // Written before the source compiled, so its time alone would say nothing changed.
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for file in ["said.txt", "read.txt"] {
        set_modified(&differs.join("installed").join(file), old);
    }
    assert_eq!(prewarm(&differs, "cargo build").1, crates(&["engine", "app", "other"]));
    assert_eq!(runs(differs.join("target/dev/debug/app")), "app part engine two");
}

/// A build script that waits, so a test decides how long Cargo runs.
const WAITS: &str = r#"
fn main() {
    let waiting = std::path::Path::new("waiting");
    std::fs::write(waiting, "").unwrap();
    while waiting.exists() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#;

fn until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(120), "still waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Copying relies on it: without this lock, a copy could hold half-written files. Versions of Cargo
/// differ in which files they lock, and how.
#[test]
fn cargo_and_a_copy_keep_each_other_out_whatever_compiles() {
    let scratch = Scratch::new();
    let main = scratch.folder("main");
    write(main.join("Cargo.toml"), &manifest("waits", "[workspace]\n"));
    write(main.join("build.rs"), WAITS);
    write(main.join("src/lib.rs"), "");
    let waiting = main.join("waiting");
    for command in ["build", "check", "test", "clippy"] {
        let _ = fs::remove_dir_all(main.join("target"));
        fs::create_dir_all(main.join("target/debug")).unwrap();
        let lock = File::create(main.join("target/debug/.cargo-lock")).unwrap();
        lock.lock().unwrap();
        let mut cargo = program("cargo", &main)
            .arg(command)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_secs(2));
        assert!(!waiting.exists(), "cargo {command} compiles during a copy");
        lock.unlock().unwrap();
        until("the build script", || waiting.exists());
        let held = matches!(lock.try_lock(), Err(TryLockError::WouldBlock));
        fs::remove_file(&waiting).unwrap();
        assert!(cargo.wait().unwrap().success(), "cargo {command}");
        assert!(held, "a copy could start while cargo {command} compiles");
        lock.try_lock().unwrap();
    }
}

#[test]
fn it_waits_for_the_closest_checkout_to_finish_compiling() {
    let scratch = Scratch::new();
    let main = repository(&scratch);
    write(main.join("engine/build.rs"), WAITS);
    write(main.join(".gitignore"), "target\nwaiting\n");
    commit(&main);
    let new = worktree(&scratch, &main, "new");
    let waiting = main.join("engine/waiting");
    let mut cargo = program("cargo", &main).arg("build").stderr(Stdio::null()).spawn().unwrap();
    until("the build script", || waiting.exists());
    let seeding = thread::spawn({
        let new = new.clone();
        move || prewarm(&new, "seed").0
    });
    thread::sleep(Duration::from_secs(1));
    assert!(!seeding.is_finished() && !new.join("target/debug").exists());
    fs::remove_file(waiting).unwrap();
    assert!(cargo.wait().unwrap().success());
    let said = seeding.join().unwrap();
    assert!(said.contains("waiting for Cargo"), "{said}");
    assert_eq!(prewarm(&new, "cargo build").1, crates(&[]));
}

#[test]
fn an_output_of_another_rust_version_starts_again_from_one_of_this_version() {
    let scratch = Scratch::new();
    let main = repository(&scratch);
    prewarm(&main, "cargo build");
    let new = worktree(&scratch, &main, "new");
    prewarm(&new, "cargo build");
    write(new.join("target/debug/old"), "");
    let info = new.join("target/.rustc_info.json");
    let said = fs::read_to_string(&info).unwrap();
    assert_eq!(prewarm(&new, "cargo build").1, crates(&[]));
    assert!(new.join("target/debug/old").exists());
    write(info, &said.replace("release: 1.", "release: 0."));
    assert_eq!(prewarm(&new, "cargo build").1, crates(&[]));
    assert!(!new.join("target/debug/old").exists());
}

/// `app` uses `a` to `h`, which use `base`. Built in the main checkout and in a worktree of it.
fn layers(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let main = scratch.folder("main");
    write(main.join("Cargo.toml"), "[workspace]\nmembers = [\"[a-hm]*\"]\nresolver = \"3\"\n");
    write(main.join(".gitignore"), "target\n");
    write(main.join("base/Cargo.toml"), &manifest("base", ""));
    write(main.join("base/src/lib.rs"), "pub fn say() -> String { \"base\".into() }\n");
    let middle = ["a", "b", "c", "d", "e", "f", "g", "h"];
    for name in middle {
        let uses = "[dependencies]\nbase = { path = \"../base\" }\n";
        write(main.join(name).join("Cargo.toml"), &manifest(name, uses));
        write(main.join(name).join("src/lib.rs"), &says(name));
    }
    let uses = middle.map(|name| format!("{name} = {{ path = \"../{name}\" }}\n")).concat();
    write(main.join("app/Cargo.toml"), &manifest("app", &format!("[dependencies]\n{uses}")));
    let said = middle.map(|name| format!("{name}::say()")).join(", ");
    write(
        main.join("app/src/main.rs"),
        &format!("fn main() {{ println!(\"{{}}\", [{said}].join(\" \")) }}\n"),
    );
    commit(&main);
    prewarm(&main, "cargo build");
    let tree = worktree(scratch, &main, "tree");
    prewarm(&tree, "cargo build");
    (main, tree)
}

fn says(name: &str) -> String {
    format!("pub fn say() -> String {{ format!(\"{name}-{{}}\", base::say()) }}\n")
}

/// Commits what changed in the main checkout, with a new lockfile.
fn move_main(main: &Path) {
    write(main.join("more/Cargo.toml"), &manifest("more", ""));
    write(main.join("more/src/lib.rs"), "");
    commit(main);
}

/// Runs `prewarm seed` while Cargo would run in `busy`, where it must copy nothing.
fn seed_beside_cargo(tree: &Path, busy: &Path) {
    let lock = File::open(busy.join("target/debug/.cargo-lock")).unwrap();
    lock.lock().unwrap();
    let (said, _) = prewarm(tree, "seed");
    assert!(!said.contains("started"), "while Cargo runs in {}: {said}", busy.display());
}

#[test]
fn a_merge_that_leaves_most_crates_out_of_date_starts_from_where_they_compiled() {
    let scratch = Scratch::new();
    let (main, tree) = layers(&scratch);
    // A branch that changed a crate itself compiles that one either way.
    write(tree.join("a/src/lib.rs"), &says("own"));
    git(&tree, "commit -q -a -m own");
    prewarm(&tree, "cargo build");
    write(main.join("base/src/lib.rs"), "pub fn say() -> String { \"new\".into() }\n");
    move_main(&main);
    git(&tree, "merge -q main -m merge");

    // None of these is a last answer. In the first, the main checkout has yet to compile it all.
    seed_beside_cargo(&tree, &main);
    prewarm(&main, "cargo build");
    seed_beside_cargo(&tree, &main);
    seed_beside_cargo(&tree, &tree);
    if cfg!(windows) {
        let open = File::open(tree.join("target/debug/deps/app.exe")).unwrap();
        let (said, _) = prewarm(&tree, "seed");
        assert!(said.contains("is in use") && !said.contains("started"), "{said}");
        drop(open);
    }
    let (said, compiled) = prewarm(&tree, "cargo build");
    assert!(said.contains(&format!("started this build from {}", main.display())), "{said}");
    assert_eq!(compiled, crates(&["a", "app"]));
    assert_eq!(
        runs(tree.join("target/debug/app")),
        "own-new b-new c-new d-new e-new f-new g-new h-new"
    );
    assert_eq!(prewarm(&tree, "cargo build").1, crates(&[]));
}

#[test]
fn a_crate_a_branch_changed_and_compiled_stays_compiled() {
    let scratch = Scratch::new();
    let (main, tree) = layers(&scratch);
    write(tree.join("a/src/lib.rs"), &says("own"));
    git(&tree, "commit -q -a -m own");
    prewarm(&tree, "cargo build");
    // Enough that a copy would leave less to compile, though it lacks `a`.
    for name in ["b", "c", "d", "e", "f", "g", "h"] {
        write(main.join(name).join("src/lib.rs"), &says("new"));
    }
    move_main(&main);
    prewarm(&main, "cargo build");
    git(&tree, "merge -q main -m merge");
    let (said, compiled) = prewarm(&tree, "cargo build");
    assert!(!said.contains("started this build"), "{said}");
    assert_eq!(compiled, crates(&["app", "b", "c", "d", "e", "f", "g", "h", "more"]));
    assert_eq!(
        runs(tree.join("target/debug/app")),
        "own-base new-base new-base new-base new-base new-base new-base new-base"
    );
}

#[test]
fn a_checkout_that_lacks_what_is_ready_here_does_not_hide_the_next_one() {
    let scratch = Scratch::new();
    let (main, tree) = layers(&scratch);
    write(tree.join("a/src/lib.rs"), &says("own"));
    git(&tree, "commit -q -a -m own");
    prewarm(&tree, "cargo build");
    for name in ["b", "c", "d", "e", "f", "g", "h"] {
        write(main.join(name).join("src/lib.rs"), &says("new"));
    }
    move_main(&main);
    prewarm(&main, "cargo build");
    git(&tree, "merge -q main -m merge");
    // The main checkout leaves only `a` and `app`, but `a` is ready here. This one leaves three.
    let next = worktree(&scratch, &main, "next");
    git(&next, "reset -q --hard worktrees/tree/HEAD");
    for name in ["b", "c"] {
        write(next.join(name).join("src/lib.rs"), &says("other"));
    }
    prewarm(&next, "cargo build");

    let (said, compiled) = prewarm(&tree, "cargo build");
    assert!(said.contains(&format!("started this build from {}", next.display())), "{said}");
    assert_eq!(compiled, crates(&["app", "b", "c"]));
    assert_eq!(
        runs(tree.join("target/debug/app")),
        "own-base new-base new-base new-base new-base new-base new-base new-base"
    );
}

/// A copy gives files the times of another checkout. Cargo would then find that nothing changed since
/// it built in a folder that prewarm does not replace, and keep a program of the old code.
#[test]
fn nothing_is_copied_when_cargo_built_in_another_folder_too() {
    let scratch = Scratch::new();
    let (main, tree) = layers(&scratch);
    let new = worktree(&scratch, &main, "new");
    write(main.join("base/src/lib.rs"), "pub fn say() -> String { \"new\".into() }\n");
    move_main(&main);
    prewarm(&main, "cargo build");
    let plain = |tree: &Path| {
        let mut cargo = program("cargo", tree);
        cargo.args(["build", "--target-dir", "target/plain"]).stderr(Stdio::null());
        assert!(cargo.status().unwrap().success());
        runs(tree.join("target/plain/debug/app"))
    };
    // One has an output of prewarm's to replace, and the other none yet.
    for tree in [tree, new] {
        assert_eq!(plain(&tree), "a-base b-base c-base d-base e-base f-base g-base h-base");
        git(&tree, "merge -q main");
        let (said, _) = prewarm(&tree, "cargo build");
        assert!(!said.contains("started this build"), "{said}");
        assert_eq!(plain(&tree), "a-new b-new c-new d-new e-new f-new g-new h-new");
    }
}
