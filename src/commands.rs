//! `test`, `check` and `clippy`: Cargo runs that share every crate with the programs.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs::{self, File},
    path::Path,
    process::Stdio,
    time::Instant,
};

use serde_json::json;

use crate::{
    cargo::{TEMP, cargo},
    checkout::{Checkout, path},
    crates::{Crate, crates},
    gate,
    programs::{beside_programs, current_key, inputs, key},
    timings,
    util::{Result, lock_file, log},
};

/// In the build output: the latest test runs that passed, by everything that went into them.
const PASSED: &str = "prewarm-passed";
const PASSED_KEPT: usize = 200;

fn known(crates: &BTreeMap<String, Crate>, chosen: &[String]) -> Result<()> {
    let is_member = |name: &str| crates.values().any(|krate| krate.member && krate.name == name);
    match chosen.iter().find(|name| !is_member(name)) {
        Some(name) => Err(format!("no crate in this workspace is named {name}").into()),
        None => Ok(()),
    }
}

/// The programs, these crates, and everything their tests compile.
pub fn check(checkout: &Checkout, chosen: &[String]) -> Result<bool> {
    let crates = crates(&checkout.root)?;
    known(&crates, chosen)?;
    let mut args = vec!["check".to_owned(), "--locked".into()];
    args.extend(beside_programs(checkout, &crates, chosen));
    args.push("--all-targets".into());
    compile(checkout, "check", &crates, chosen, args, &[])
}

/// Clippy on these crates or on every one, with warnings as errors.
pub fn clippy(checkout: &Checkout, chosen: &[String]) -> Result<bool> {
    let crates = crates(&checkout.root)?;
    known(&crates, chosen)?;
    let mut args = vec!["clippy".to_owned(), "--locked".into()];
    match chosen {
        [] => args.push("--workspace".into()),
        _ => args.extend(chosen.iter().flat_map(|name| ["--package".into(), name.clone()])),
    }
    args.push("--all-targets".into());
    compile(checkout, "clippy", &crates, chosen, args, &["--", "-D", "warnings"])
}

fn compile(
    checkout: &Checkout,
    kind: &str,
    crates: &BTreeMap<String, Crate>,
    chosen: &[String],
    args: Vec<String>,
    last: &[&str],
) -> Result<bool> {
    let args: Vec<OsString> = args
        .iter()
        .map(String::as_str)
        .chain(["--timings"])
        .chain(last.iter().copied())
        .map(Into::into)
        .collect();
    let run = cargo(checkout, &args, None, Stdio::inherit())?;
    let report = timings::take_report(&checkout.target_dir());
    let total = run.seed + run.compile;
    let details = json!({
        "crates": chosen,
        "ms": { "seed": run.seed, "compile": run.compile, "total": total },
    });
    timings::record(checkout, kind, run.ok, Some((&report, crates)), details);
    Ok(run.ok)
}

/// Empties the folder, and keeps other test runs out of it for as long as the lock is held. `None`
/// when one has it.
fn empty(folder: &Path) -> Result<Option<File>> {
    fs::create_dir_all(folder.parent().unwrap_or(folder))?;
    let lock = lock_file(&folder.with_extension("lock"))?;
    if lock.try_lock().is_err() {
        return Ok(None);
    }
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder)?;
    Ok(Some(lock))
}

/// The flags for each of a crate's test targets: `--lib`, or `--test` and a name.
fn tests(krate: &Crate) -> impl Iterator<Item = &[String]> {
    krate.tests.chunk_by(|_, next| !next.starts_with("--"))
}

/// These crates' tests, in one Cargo run. It is skipped when they passed with the same inputs.
pub fn test(checkout: &Checkout, chosen: &[String]) -> Result<bool> {
    if chosen.is_empty() {
        return Err("name the crates to test".into());
    }
    let started = Instant::now();
    let crates = crates(&checkout.root)?;
    known(&crates, chosen)?;
    let mut args = vec!["test".to_owned(), "--locked".into()];
    args.extend(beside_programs(checkout, &crates, chosen));
    // Cargo takes `--lib` once, for every crate.
    let mut targets: Vec<&[String]> = Vec::new();
    for krate in crates.values().filter(|krate| chosen.contains(&krate.name)) {
        for target in tests(krate) {
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
    }
    // They pick the tests of a program too, when it has a target of that name.
    let programs = checkout.config.programs.as_ref();
    let runs = |krate: &&Crate| {
        chosen.contains(&krate.name)
            || programs.is_some_and(|programs| programs.packages.contains(&krate.name))
                && tests(krate).any(|target| targets.contains(&target))
    };
    let tested: Vec<_> = crates.values().filter(runs).map(|krate| krate.name.clone()).collect();
    let inputs = inputs(checkout, &crates, &tested, true);
    args.extend(targets.into_iter().flatten().cloned());

    // Tests see every variable, so a pass counts only with the same ones. These say where and how fast.
    let same = |name: &OsString| {
        TEMP.iter().chain(&["CARGO_BUILD_JOBS", gate::FOLDER]).all(|other| name != other)
    };
    let env: BTreeMap<String, String> = env::vars_os()
        .filter(|(name, _)| same(name))
        .map(|(name, value)| (name.to_string_lossy().into(), value.to_string_lossy().into()))
        .collect();
    let now = || {
        Ok::<_, crate::util::Error>(key(
            &[current_key(checkout, &args, &inputs)?],
            &env,
            &BTreeMap::new(),
        ))
    };
    let before = now()?;
    let file = checkout.target_dir().join(PASSED);
    let passed = fs::read_to_string(&file).unwrap_or_default();
    if passed.lines().any(|key| key == before) {
        log!("the tests of {} already passed with everything as it is now", chosen.join(" and "));
        let ms = started.elapsed().as_millis();
        let details = json!({ "crates": chosen, "passedBefore": true, "ms": { "total": ms } });
        timings::record(checkout, "test", true, None, details);
        return Ok(true);
    }
    let run_args: Vec<OsString> =
        args.iter().map(String::as_str).chain(["--timings"]).map(Into::into).collect();
    let temp = checkout.config.test_temp.as_ref().map(|folder| path(&checkout.root, folder));
    // Another test run here may have it. Then these tests use the system's.
    let held = temp.as_deref().map(empty).transpose()?.flatten();
    let own = temp.as_deref().filter(|_| held.is_some());
    let run = cargo(checkout, &run_args, own, Stdio::inherit())?;
    if let (Some(temp), Some(_)) = (&temp, &held) {
        // What a test left running may have a file open. The next run clears it.
        let _ = fs::remove_dir_all(temp);
    }
    let report = timings::take_report(&checkout.target_dir());
    // An edit meanwhile may not be what was tested.
    if run.ok && now()? == before {
        // Another test run here may have passed meanwhile.
        let passed = fs::read_to_string(&file).unwrap_or_default();
        let latest = [before.as_str()].into_iter().chain(passed.lines()).take(PASSED_KEPT);
        let _ = fs::write(&file, latest.collect::<Vec<_>>().join("\n"));
    }
    let details = json!({
        "crates": chosen,
        "ms": { "seed": run.seed, "compile": run.compile, "test": run.run, "total": started.elapsed().as_millis() },
    });
    timings::record(checkout, "test", run.ok, Some((&report, &crates)), details);
    Ok(run.ok)
}
