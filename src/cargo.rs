use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::Instant,
};

use crate::{
    checkout::{Checkout, path},
    config::Value,
    gate, seed,
    util::{Result, log},
    wrapper,
};

/// The variables that name the folder for temporary files, on Windows and elsewhere.
pub const TEMP: [&str; 3] = ["TMP", "TEMP", "TMPDIR"];

/// What one Cargo run did, with how many milliseconds each step took.
#[derive(Default)]
pub struct Run {
    pub ok: bool,
    pub seed: u128,
    pub compile: u128,
    /// Running what it compiled, such as tests.
    pub run: u128,
}

/// Whether Cargo runs on a machine that starts empty each time and builds in one folder.
fn ci() -> bool {
    env::var_os("CI").is_some_and(|value| !value.is_empty())
}

/// The variables that change what compiles: `env` and `set` from the settings.
pub fn build_env(checkout: &Checkout) -> Result<BTreeMap<String, String>> {
    let config = &checkout.config;
    let listed = |name: &str| {
        config.env.iter().any(|listed| match listed.strip_suffix('*') {
            Some(start) => name.starts_with(start),
            None => name == listed,
        })
    };
    let mut found = BTreeMap::new();
    for (name, value) in &config.set {
        let value = match value {
            Value::Text(text) => text.clone(),
            Value::File { file } => fs::read_to_string(path(&checkout.root, file))
                .map_err(|error| format!("prewarm.toml sets {name} from {file}: {error}"))?,
        };
        found.insert(name.clone(), value);
    }
    for root in [&checkout.main, &checkout.root] {
        for file in &config.env_files {
            let text = fs::read_to_string(path(root, file)).unwrap_or_default();
            found.extend(parse_env(&text).filter(|(name, _)| listed(name)));
        }
    }
    let own: Vec<_> = env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| listed(name) || config.set.contains_key(name))
        .collect();
    found.extend(own);
    Ok(found)
}

/// `NAME=value` lines, where quotes may surround the value.
fn parse_env(text: &str) -> impl Iterator<Item = (String, String)> {
    text.lines().filter_map(|line| {
        let line = line.trim();
        let (name, value) = line.strip_prefix("export ").unwrap_or(line).split_once('=')?;
        if name.starts_with('#') {
            return None;
        }
        let value = value.trim();
        let value = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split(quote).next().unwrap_or_default(),
            _ => value.split(" #").next().unwrap_or_default().trim_end(),
        };
        Some((name.trim().to_owned(), value.to_owned()))
    })
}

/// Runs Cargo in the checkout's build output, which starts from another checkout's. `temp` is where
/// it and what it runs put temporary files.
pub fn cargo(
    checkout: &Checkout,
    args: &[OsString],
    temp: Option<&Path>,
    stdout: Stdio,
) -> Result<Run> {
    let mut run = Run::default();
    let mut since = Instant::now();
    let mut spent = || {
        let ms = since.elapsed().as_millis();
        since = Instant::now();
        ms
    };
    let target = checkout.target_dir();
    // `cargo +nightly`, which rustc takes too.
    let toolchain = args.first().and_then(|arg| arg.to_str()).filter(|arg| arg.starts_with('+'));
    let rust = wrapper::rust(checkout, toolchain);
    if let Some(rust) = &rust {
        seed::seed(checkout, rust)?;
    }
    for folder in &checkout.config.create {
        fs::create_dir_all(path(&checkout.root, folder))?;
    }
    run.seed = spent();

    let mut cargo = command();
    cargo
        .args(args)
        .current_dir(&checkout.root)
        .envs(build_env(checkout)?)
        .env("CARGO_TARGET_DIR", &target)
        // It changes every crate, so one shell with it compiles everything, and so does the next
        // shell without it.
        .env_remove("RUSTC_BOOTSTRAP")
        .stdout(stdout)
        .stderr(Stdio::piped());
    if let Some(temp) = temp {
        cargo.envs(TEMP.map(|name| (name, temp)));
    }
    if !ci() {
        if env::var_os("CARGO_BUILD_JOBS").is_none() {
            // Half the cores, so the computer stays usable.
            let cores = thread::available_parallelism().map_or(1, |cores| cores.get());
            cargo.env("CARGO_BUILD_JOBS", cores.div_ceil(2).to_string());
        }
        let remaps = rust.as_ref().is_some_and(|rust| rust.remaps);
        if remaps && env::var_os("RUSTC_WRAPPER").is_none() {
            cargo
                .env("RUSTC_WRAPPER", env::current_exe()?)
                .env(wrapper::ARGS, serde_json::to_string(&checkout.config.rustc)?);
        }
    }
    if let Some(folder) = env::var_os(gate::FOLDER)
        && let Err(error) = gate::read(Path::new(&folder))
    {
        log!("huge crates don't wait for each other: {error}");
    }
    let mut child = cargo.spawn().map_err(|error| format!("could not start cargo: {error}"))?;
    let cleaning = thread::spawn(move || seed::delete_dropped(&target));
    let mut compiled = false;
    if let Some(stderr) = child.stderr.take() {
        let mut lines = BufReader::new(stderr);
        let mut line = Vec::new();
        while lines.read_until(b'\n', &mut line)? > 0 {
            let said = String::from_utf8_lossy(&line);
            let said = said.trim_start();
            // The report is read, then removed.
            if !said.starts_with("Timing report saved to ") {
                std::io::stderr().write_all(&line)?;
            }
            if !compiled && said.starts_with("Finished ") {
                compiled = true;
                run.compile = spent();
            }
            line.clear();
        }
    }
    run.ok = child.wait()?.success();
    if compiled {
        run.run = spent();
    } else {
        run.compile = spent();
    }
    let _ = cleaning.join();
    Ok(run)
}

/// Cargo, and so each compiler it starts, behind whatever else the computer does.
fn command() -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
        let mut cargo = Command::new("cargo");
        cargo.creation_flags(BELOW_NORMAL_PRIORITY_CLASS);
        cargo
    }
    #[cfg(not(windows))]
    {
        let mut nice = Command::new("nice");
        nice.args(["-n", "5", "cargo"]);
        nice
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_files_give_names_and_values() {
        let text = "# A=1\n\nB=2 # two\nexport C=\"3 # 3\"\nD='4'\nE=\nnone";
        let expected = [("B", "2"), ("C", "3 # 3"), ("D", "4"), ("E", "")];
        assert!(parse_env(text).eq(expected.map(|(name, value)| (name.into(), value.into()))));
    }
}
