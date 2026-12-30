//! The programs `build` makes, kept once per distinct set of everything that goes into them. A
//! checkout whose sources match something already built starts without Cargo, and a program that
//! runs never blocks a build.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime},
};

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    cargo::{build_env, cargo},
    checkout::{Checkout, Content, Edits, inside, path, state, submodules},
    config::Programs,
    crates::{Crate, crates},
    download, rewrite, seed, timings,
    util::{Result, git, lock_file, log, names, real, set_modified, within, without_hash},
    wrapper,
};

/// Older ones are deleted, but never those of the settings' branch.
const KEPT: usize = 6;
/// How the folders end that programs are put together in.
const PARTIAL: &str = ".partial";

pub fn programs(checkout: &Checkout) -> Result<&Programs> {
    let programs = checkout.config.programs.as_ref();
    programs.ok_or_else(|| "prewarm.toml has no [programs] to build".into())
}

/// In one Cargo run. Built apart, Cargo picks the features of what they share for each of them,
/// and compiles it twice.
fn build_args(programs: &Programs) -> Vec<String> {
    let mut args = vec!["build".to_owned()];
    args.extend(package_args(&programs.packages));
    args.extend(programs.args.iter().cloned());
    // No example is built, but this turns on the features that dev-dependencies add, as a test run
    // does, so tests compile no second copy of anything.
    args.extend(["--bins", "--examples"].map(String::from));
    args
}

fn package_args(packages: &[String]) -> impl Iterator<Item = String> {
    packages.iter().flat_map(|package| ["--package".to_owned(), package.clone()])
}

/// Arguments that select `chosen` beside the programs, so every crate they share is the one the
/// programs compile. Their own default features come back on, which the programs' `args` may turn
/// off.
pub fn beside_programs(
    checkout: &Checkout,
    crates: &BTreeMap<String, Crate>,
    chosen: &[String],
) -> Vec<String> {
    let none = Vec::new();
    let (packages, more) = match &checkout.config.programs {
        Some(programs) => (&programs.packages, &programs.args),
        None => (&none, &none),
    };
    let own: Vec<String> = chosen.iter().filter(|name| !packages.contains(name)).cloned().collect();
    let mut args: Vec<String> = package_args(packages).chain(package_args(&own)).collect();
    args.extend(more.iter().cloned());
    if !packages.is_empty() {
        for krate in crates.values().filter(|krate| own.contains(&krate.name) && krate.has_defaults)
        {
            args.extend(["--features".to_owned(), format!("{}/default", krate.name)]);
        }
    }
    args
}

/// The files and folders that go into these crates, and with `tests` into their tests: the
/// workspace's settings, every crate's manifest, the crates and every crate from a folder they use,
/// and `inputs` from the settings. A crate in a submodule counts all of it.
pub fn inputs(
    checkout: &Checkout,
    crates: &BTreeMap<String, Crate>,
    chosen: &[String],
    tests: bool,
) -> Vec<String> {
    let mut folders = BTreeSet::new();
    let mut waiting: Vec<&str> = Vec::new();
    for krate in crates.values().filter(|krate| chosen.contains(&krate.name)) {
        waiting.push(&krate.folder);
        if tests {
            waiting.extend(krate.dev_uses.iter().map(String::as_str));
        }
    }
    while let Some(folder) = waiting.pop() {
        if folders.insert(folder) {
            waiting.extend(crates[folder].uses.iter().map(String::as_str));
        }
    }
    let submodules = submodules(&checkout.root);
    let whole = |folder: &str| {
        let submodule = submodules.iter().find(|submodule| inside(submodule, folder));
        submodule.cloned().unwrap_or_else(|| folder.to_owned())
    };
    let settings = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo", "prewarm.toml"];
    // Cargo reads those of the whole workspace, and so do some build scripts.
    let manifests = crates
        .keys()
        .filter(|folder| !folder.is_empty() && !folders.contains(folder.as_str()))
        .filter(|folder| !submodules.iter().any(|submodule| inside(submodule, folder)))
        .map(|folder| format!("{folder}/Cargo.toml"))
        .collect::<Vec<_>>();
    let all: BTreeSet<String> = settings
        .map(String::from)
        .into_iter()
        .chain(manifests)
        .chain(folders.into_iter().map(whole))
        .chain(checkout.config.inputs.iter().cloned())
        .collect();
    all.into_iter().collect()
}

/// Every file of these inputs, and its content as Git stores it: the same whether it is
/// committed, edited or new.
fn contents(root: &Path, inputs: &[String]) -> Result<BTreeMap<String, String>> {
    let mut contents = BTreeMap::new();
    let mut edited: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let submodules = submodules(root);
    for (file, content) in state(root, inputs, Edits::Read)? {
        match content {
            Content::Blob(blob) => {
                contents.insert(file, blob);
            }
            Content::Edited => {
                let submodule = submodules.iter().find(|submodule| inside(submodule, &file));
                edited.entry(submodule.cloned().unwrap_or_default()).or_default().push(file);
            }
            Content::Folder(_) => {}
        }
    }
    // Each repository's own Git, whose settings say how it stores a file.
    for (submodule, files) in edited {
        let from_it = |file: &String| file[submodule.len()..].trim_start_matches('/').to_owned();
        let listed: Vec<String> = files.iter().map(from_it).collect();
        let mut git = Command::new("git")
            .args(["hash-object", "--stdin-paths"])
            .current_dir(root.join(&submodule))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut stdin = git.stdin.take().ok_or("git takes the files' names")?;
        let writing = std::thread::spawn(move || stdin.write_all(listed.join("\n").as_bytes()));
        let output = git.wait_with_output()?;
        writing.join().map_err(|_| "git took no names")??;
        let blobs = String::from_utf8(output.stdout)?;
        if !output.status.success() || blobs.lines().count() != files.len() {
            return Err("git could not read every edited file".into());
        }
        contents.extend(files.into_iter().zip(blobs.lines().map(str::to_owned)));
    }
    Ok(contents)
}

/// `contents` as a commit has them.
fn committed(root: &Path, inputs: &[String], commit: &str) -> Result<BTreeMap<String, String>> {
    fn add(
        root: &Path,
        commit: &str,
        inputs: &[&str],
        start: &str,
        contents: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        let listed = git(root, &[&["ls-tree", "-r", "-z", commit, "--"], inputs].concat())?;
        for entry in listed.split('\0') {
            // `<mode> <type> <object>\t<path>`
            let Some((details, file)) = entry.split_once('\t') else {
                continue;
            };
            let details: Vec<_> = details.split(' ').collect();
            match details[..] {
                ["120000", ..] => {}
                [_, "commit", inner] => {
                    add(&root.join(file), inner, &["."], &format!("{start}{file}/"), contents)?;
                }
                [_, _, blob] => {
                    contents.insert(format!("{start}{file}"), blob.to_owned());
                }
                _ => {}
            }
        }
        Ok(())
    }
    let mut contents = BTreeMap::new();
    let inputs: Vec<_> = inputs.iter().map(String::as_str).collect();
    add(root, commit, &inputs, "", &mut contents)?;
    Ok(contents)
}

/// Names a build by everything that goes into it, wherever the checkout is.
pub fn key(
    args: &[String],
    env: &BTreeMap<String, String>,
    contents: &BTreeMap<String, String>,
) -> String {
    let mut hash = Sha256::new();
    let named = [env, contents].into_iter().flat_map(|map| map.iter().flat_map(|(a, b)| [a, b]));
    let system = [env::consts::OS, env::consts::ARCH].into_iter();
    for part in system.chain(args.iter().chain(named).map(String::as_str)) {
        hash.update(part.len().to_le_bytes());
        hash.update(part);
    }
    hash.finalize()[..10].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The key of a test run's or a build's inputs as they are now.
pub fn current_key(checkout: &Checkout, args: &[String], inputs: &[String]) -> Result<String> {
    Ok(key(args, &key_env(checkout)?, &contents(&checkout.root, inputs)?))
}

/// What outside the checkout's files decides what compiles.
fn key_env(checkout: &Checkout) -> Result<BTreeMap<String, String>> {
    let mut env = build_env(checkout)?;
    // A toolchain file can name a channel, whose compiler changes.
    env.extend(wrapper::rust(checkout, None).map(|rust| ("rustc -vV".to_owned(), rust.version)));
    Ok(env)
}

struct Build<'a> {
    checkout: &'a Checkout,
    programs: &'a Programs,
    crates: BTreeMap<String, Crate>,
    args: Vec<String>,
    inputs: Vec<String>,
    cache: PathBuf,
}

impl<'a> Build<'a> {
    fn new(checkout: &'a Checkout) -> Result<Self> {
        let programs = programs(checkout)?;
        let crates = crates(&checkout.root)?;
        Ok(Self {
            args: build_args(programs),
            inputs: inputs(checkout, &crates, &programs.packages, false),
            cache: path(&checkout.main, &programs.cache),
            crates,
            checkout,
            programs,
        })
    }

    fn key(&self) -> Result<String> {
        current_key(self.checkout, &self.args, &self.inputs)
    }

    fn files(&self) -> impl Iterator<Item = String> {
        self.programs.bins.iter().map(|bin| format!("{bin}{}", env::consts::EXE_SUFFIX))
    }

    /// Whether this folder has every program.
    fn complete(&self, folder: &Path) -> bool {
        self.files().all(|file| folder.join(file).exists())
    }

    /// Downloads the programs that CI built for this key.
    fn fetch(&self, key: &str) -> bool {
        let Some(workflow) = &self.programs.workflow else {
            return false;
        };
        let started = Instant::now();
        let partial = self.partial(key);
        let fetched =
            download::download(self.checkout, self.programs, workflow, &artifact(key), &partial);
        let placed = match fetched {
            Ok(true) if self.complete(&partial) => {
                // GitHub's archives do not keep that a file is a program.
                #[cfg(unix)]
                for file in self.files() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        fs::set_permissions(partial.join(file), fs::Permissions::from_mode(0o755));
                }
                self.place(&partial, key).is_ok()
            }
            Ok(_) => false,
            Err(error) => {
                log!("could not ask GitHub for the programs: {error}");
                false
            }
        };
        let _ = fs::remove_dir_all(&partial);
        if placed {
            let ms = started.elapsed().as_millis();
            let details = json!({ "key": key, "ms": { "download": ms, "total": ms } });
            timings::record(self.checkout, "build", true, None, details);
        }
        placed
    }

    /// Lets one process at a time put these programs in the cache. The others then find them.
    fn lock(&self, key: &str) -> Result<fs::File> {
        fs::create_dir_all(&self.cache)?;
        let lock = lock_file(&self.cache.join(format!("{key}.lock")))?;
        if lock.try_lock().is_err() {
            log!("waiting for another prewarm, which is getting the same programs");
            lock.lock()?;
        }
        Ok(lock)
    }

    /// Where this process puts programs together. An edit during a build can lead another here too.
    fn partial(&self, key: &str) -> PathBuf {
        self.cache.join(format!("{key}.{}{PARTIAL}", std::process::id()))
    }

    /// Moves programs into the cache. Some may be there: another process placed them, or they ran
    /// while the rest of the folder was deleted.
    fn place(&self, partial: &Path, key: &str) -> Result<()> {
        let folder = self.cache.join(key);
        fs::create_dir_all(&folder)?;
        // The programs come last, as a folder with all of them is ready. CI adds their debug symbols.
        let programs: Vec<_> = self.files().collect();
        let others = names(partial).into_iter().filter(|file| !programs.contains(file));
        for file in others.collect::<Vec<_>>().iter().chain(&programs) {
            let placed = folder.join(file);
            if !placed.exists()
                && let Err(error) = fs::rename(partial.join(file), &placed)
                && !placed.exists()
            {
                return Err(error.into());
            }
        }
        Ok(())
    }

    /// Copies what Cargo built into the cache.
    fn save(&self, key: &str) -> Result<()> {
        let partial = self.partial(key);
        let _ = fs::remove_dir_all(&partial);
        fs::create_dir_all(&partial)?;
        for file in self.files() {
            fs::copy(self.checkout.target_dir().join("debug").join(&file), partial.join(&file))?;
        }
        self.place(&partial, key)?;
        let _ = fs::remove_dir_all(&partial);
        Ok(())
    }

    /// Deletes the programs used longest ago. One that still runs stays.
    fn prune(&self, key: &str) -> Result<()> {
        let mut keys: Vec<_> = fs::read_dir(&self.cache)?
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| {
                Some((
                    entry.metadata().ok()?.modified().ok()?,
                    entry.file_name().into_string().ok()?,
                ))
            })
            .collect();
        keys.retain(|(at, name)| {
            let partial = name.ends_with(PARTIAL);
            // A download takes minutes, so a killed process left this one.
            if partial && at.elapsed().is_ok_and(|age| age > Duration::from_secs(60 * 60)) {
                let _ = fs::remove_dir_all(self.cache.join(name));
            }
            !partial
        });
        keys.sort();
        keys.reverse();
        if keys.len() <= KEPT {
            return Ok(());
        }
        // Every new checkout starts from this branch's, however many edits were built since.
        let branch = format!("origin/{}", self.programs.branch);
        let branch = committed(&self.checkout.root, &self.inputs, &branch)
            .and_then(|contents| Ok(self::key(&self.args, &key_env(self.checkout)?, &contents)));
        for (_, old) in keys.into_iter().skip(KEPT) {
            if old != key && !branch.as_ref().is_ok_and(|branch| *branch == old) {
                let _ = fs::remove_dir_all(self.cache.join(&old));
                let _ = fs::remove_file(self.cache.join(format!("{old}.lock")));
            }
        }
        Ok(())
    }

    /// Files that Cargo says went into the programs, which `inputs` misses. A change to one would
    /// leave an old program in use.
    fn missed(&self) -> Result<BTreeSet<String>> {
        let root = &self.checkout.root;
        let debug = self.checkout.target_dir().join("debug");
        let folders: HashMap<&str, &str> = self
            .crates
            .values()
            .filter(|krate| self.inputs.iter().any(|input| inside(input, &krate.folder)))
            .map(|krate| (krate.name.as_str(), krate.folder.as_str()))
            .collect();
        let mut read = seed::watched(&debug.join("build"), root, &folders);
        let fingerprints = debug.join(".fingerprint");
        for unit in names(&fingerprints) {
            let Some(folder) = folders.get(without_hash(&unit)) else {
                continue;
            };
            for name in names(&fingerprints.join(&unit)) {
                // Not what only its tests read.
                if name.starts_with("dep-") && !name.starts_with("dep-test-") {
                    let bytes = fs::read(fingerprints.join(&unit).join(name))?;
                    read.extend(rewrite::read_files(&bytes, root, folder));
                }
            }
        }
        // Clippy ran in this folder too, and its settings change no program.
        let settled: Vec<&str> = [self.checkout.config.target_dir.as_str()]
            .into_iter()
            .chain(["clippy.toml", ".clippy.toml"])
            .chain(self.inputs.iter().map(String::as_str))
            .collect();
        let known = |file: &str| settled.iter().any(|input| inside(input, file));
        read.retain(|file| {
            // Through a link too, such as an installed package that is a folder of this checkout.
            let linked = || real(&path(root, file)).ok().and_then(|file| within(root, &file));
            !known(file) && path(root, file).is_file() && !linked().is_some_and(|file| known(&file))
        });
        Ok(read)
    }

    fn compile(&self, asked: Instant, mut key: String) -> Result<Option<String>> {
        let lookup = asked.elapsed().as_millis();
        let args: Vec<_> =
            self.args.iter().map(String::as_str).chain(["--timings"]).map(Into::into).collect();
        loop {
            log!("building {} ({key})", self.programs.bins.join(" and "));
            // A macro can print there, and `build` answers with nothing but the folder.
            let run = cargo(self.checkout, &args, None, io::stderr().into())?;
            let report = timings::take_report(&self.checkout.target_dir());
            let details = json!({
                "key": key,
                "ms": { "lookup": lookup, "seed": run.seed, "compile": run.compile, "total": asked.elapsed().as_millis() },
            });
            timings::record(self.checkout, "build", run.ok, Some((&report, &self.crates)), details);
            if !run.ok {
                return Ok(None);
            }
            let missed = self.missed()?;
            if !missed.is_empty() {
                let missed: Vec<_> = missed.into_iter().collect();
                log!(
                    "WARNING: the programs read files that `inputs` in prewarm.toml misses, so a change to one would go unnoticed: {}",
                    missed.join(", ")
                );
            }
            // An edit meanwhile makes the programs a mix, so they compile again.
            let now = self.key()?;
            if now == key {
                self.save(&key)?;
                return Ok(Some(key));
            }
            key = now;
            if self.complete(&self.cache.join(&key)) {
                return Ok(Some(key));
            }
        }
    }
}

/// The folder with the programs for the checkout as it is now, built when nobody has. `None` when
/// they do not compile.
pub fn build(checkout: &Checkout) -> Result<Option<PathBuf>> {
    let asked = Instant::now();
    let build = Build::new(checkout)?;
    let mut key = build.key()?;
    if !build.complete(&build.cache.join(&key)) {
        let _lock = build.lock(&key)?;
        if !build.complete(&build.cache.join(&key)) && !build.fetch(&key) {
            match build.compile(asked, key)? {
                Some(built) => key = built,
                None => return Ok(None),
            }
        }
    }
    let folder = build.cache.join(&key);
    // The time says when they were last used.
    let _ = set_modified(&folder, SystemTime::now());
    build.prune(&key)?;
    Ok(Some(folder))
}

/// Downloads the programs when CI built them. It never compiles.
pub fn fetch(checkout: &Checkout) -> Result<Option<PathBuf>> {
    let build = Build::new(checkout)?;
    let key = build.key()?;
    let folder = build.cache.join(&key);
    if !build.complete(&folder) {
        let _lock = build.lock(&key)?;
        if !build.complete(&folder) && !build.fetch(&key) {
            return Ok(None);
        }
    }
    Ok(Some(folder))
}

pub fn program_key(checkout: &Checkout) -> Result<String> {
    Build::new(checkout)?.key()
}

/// What CI names the programs it uploads.
pub fn artifact(key: &str) -> String {
    format!("programs-{}-{}-{key}", env::consts::OS, env::consts::ARCH)
}
