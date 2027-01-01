//! Starts a new build output from another checkout's, so only what differs from it compiles. On a
//! file system that shares blocks between copies, it takes no disk space until one side changes.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime},
};

use crate::{
    checkout::{Checkout, Content, Edits, State, inside, path, state, submodules},
    crates::{Crate, crates},
    rewrite,
    util::{
        Error, Result, lock_file, log, modified, names, parallel, plain, set_modified, within,
        without_hash,
    },
    wrapper::Rust,
};

/// What Cargo needs to find a crate compiled.
const CARGO_FOLDERS: [&str; 3] = ["debug/deps", "debug/build", "debug/.fingerprint"];
/// rustc's data for compiling part of a crate again, which `wrapper` makes work in any folder.
const INCREMENTAL: &str = "debug/incremental";
/// A crate has data per way it compiles: built, checked or under Clippy, with or without its
/// tests. Other features and lockfiles leave more behind, which nothing removes.
const INCREMENTAL_KINDS: usize = 6;
/// Cargo's answers from rustc, among them which version compiled the output.
const RUSTC_INFO: &str = ".rustc_info.json";
/// Copies mostly wait for the disk.
const COPIERS: usize = 16;
/// Bytes.
const SMALL: u64 = 64 * 1024;
/// Each reads a checkout with up to two `git` processes per repository in it.
const READERS: usize = 6;
/// How long to wait for a closer checkout that is compiling: about what each crate that the next
/// one leaves would take. With no other to copy, about what every crate would.
const WAIT_PER_CRATE: Duration = Duration::from_secs(10);
const WAIT_FOR_ONLY: Duration = Duration::from_secs(45 * 60);
/// How many fewer crates a copy must leave to compile to replace a build output. Choosing and
/// copying one takes about as long as two or three.
const WORTH_REPLACING: usize = 5;
/// What `base` was when prewarm last looked for an output to copy.
const BASE: &str = "prewarm-base";

/// Makes sure the checkout has a build output, compiled by this version of Rust. One that a rebase
/// left mostly out of date is replaced when another checkout has compiled the same since.
pub fn seed(checkout: &Checkout, rust: &Rust) -> Result<()> {
    let target = checkout.target_dir();
    let debug = target.join("debug");
    let base = base(&checkout.root);
    let looked = || fs::read_to_string(target.join(BASE)).is_ok_and(|last| last == base);
    if debug.exists() && !other_rust(&target, &rust.version) && looked() {
        return Ok(());
    }
    fs::create_dir_all(&target)?;
    // One process at a time starts an output. The others then find it started.
    let lock = lock_file(&target.join("prewarm.lock"))?;
    if let Err(TryLockError::WouldBlock) = lock.try_lock() {
        log!("waiting for another prewarm, which is starting {}", debug.display());
        lock.lock()?;
    }
    if debug.exists() && other_rust(&target, &rust.version) {
        drop_output(&target)?;
    }
    if debug.exists() && (looked() || is_busy(&debug)) {
        return Ok(());
    }
    let started = if !other_outputs(checkout) {
        start(checkout, rust, &target)
    } else if debug.exists() {
        Ok(Started::Kept)
    } else {
        Err("Cargo built in another folder here, which would miss changes after a copy".into())
    };
    match started {
        // Cargo compiles what is out of date in it, as always.
        Ok(Started::KeptForNow) => return Ok(()),
        Err(_) if debug.exists() => return Ok(()),
        Err(error) => log!("every crate compiles, as no other build could be copied: {error}"),
        Ok(Started::Copied) if !rust.moves_incremental => {
            log!(
                "the first edit of each crate compiles all of it: this Rust reuses no incremental data from another folder"
            );
        }
        Ok(_) => {}
    }
    fs::create_dir_all(&debug)?;
    fs::write(target.join(BASE), base)?;
    Ok(())
}

/// What changes when a rebase or merge moves what most crates build on: the lockfile, and which
/// commit each submodule is at. It runs before every build, so it reads files and starts no Git.
fn base(root: &Path) -> String {
    let heads = submodules(root).into_iter().map(|submodule| {
        let folder = root.join(submodule);
        let link = fs::read_to_string(folder.join(".git")).unwrap_or_default();
        let git = folder.join(link.trim().strip_prefix("gitdir: ").unwrap_or(".git"));
        fs::read_to_string(git.join("HEAD")).unwrap_or_default()
    });
    let lockfile = fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    heads.chain([lockfile]).collect()
}

/// Whether Cargo built here in another folder too, such as a plain `cargo build` or a release. A copy
/// gives files that changed here times from before they did, and Cargo would not see the change there.
fn other_outputs(checkout: &Checkout) -> bool {
    let own = checkout.target_dir();
    [checkout.root.join("target"), own.clone()].iter().any(|parent| {
        names(parent).iter().filter(|name| !name.starts_with("prewarm-")).any(|name| {
            let folder = parent.join(name);
            // A build for another platform has a folder around it.
            let mut outputs = names(&folder).into_iter().map(|name| folder.join(name));
            (folder != own.join("debug") && folder.join(".fingerprint").exists())
                || (folder != own && outputs.any(|output| output.join(".fingerprint").exists()))
        })
    })
}

/// Moves away an output that another version of Rust compiled. Cargo would compile every crate
/// again in it, where a copy may have them.
fn drop_output(target: &Path) -> Result<()> {
    match move_away(target) {
        Ok(()) => log!("starting the build output again, as another version of Rust compiled it"),
        Err(error) => log!("every crate compiles: another Rust compiled the output, and {error}"),
    }
    Ok(())
}

/// Windows refuses while a program in the output runs, or a file in it is open. This moves it and
/// back. Killed in between, or unable to move it back, the next start finds none and copies one.
fn can_move(target: &Path) -> Result<()> {
    let (debug, moved) = (target.join("debug"), target.join(format!("{DROPPED}not")));
    if is_busy(&debug) {
        return Err(format!("Cargo is running in {}", debug.display()).into());
    }
    fs::rename(&debug, &moved)
        .map_err(|error| format!("{} is in use: {error}", debug.display()))?;
    let _ = fs::rename(&moved, &debug);
    Ok(())
}

fn move_away(target: &Path) -> Result<()> {
    let debug = target.join("debug");
    if hold(&debug, None)?.is_none() {
        return Err(format!("Cargo is running in {}", debug.display()).into());
    }
    let at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    fs::rename(&debug, target.join(format!("{DROPPED}{}", at.as_nanos())))
        .map_err(|error| format!("{} is in use: {error}", debug.display()))?;
    let _ = fs::remove_file(target.join(RUSTC_INFO));
    Ok(())
}

const DROPPED: &str = "prewarm-dropped-";

/// Deletes outputs moved away earlier. It takes a while, so it runs beside Cargo.
pub fn delete_dropped(target: &Path) {
    for name in names(target).iter().filter(|name| name.starts_with(DROPPED)) {
        // A file still open stays for the next run.
        let _ = fs::remove_dir_all(target.join(name));
    }
}

/// Whether Cargo last used another version of Rust there. False when it did not say.
fn other_rust(target: &Path, rust: &str) -> bool {
    let Ok(info) = fs::read_to_string(target.join(RUSTC_INFO)) else {
        return false;
    };
    let quoted = serde_json::to_string(rust).unwrap_or_default();
    !info.contains(quoted.trim_matches('"'))
}

/// Cargo's lock on a build output, so no Cargo writes there while it is held. The system frees
/// Cargo's own when it ends, so it never says a dead one runs. `None` when Cargo still ran at
/// `until`, or right away without one.
///
/// It must be exclusive: newer versions of Cargo hold this file shared, only to keep out older
/// ones, and lock each other out with another file.
fn hold(debug: &Path, until: Option<Instant>) -> io::Result<Option<File>> {
    let lock = lock_file(&debug.join(".cargo-lock"))?;
    let mut told = false;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) => {}
        }
        if until.is_none_or(|until| Instant::now() >= until) {
            return Ok(None);
        }
        if !told {
            log!("waiting for Cargo in {}, the closest build to copy", debug.display());
            told = true;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// Whether Cargo runs in this output.
fn is_busy(debug: &Path) -> bool {
    matches!(hold(debug, None), Ok(None))
}

/// A checkout with a build output to copy.
struct Source {
    root: PathBuf,
    target: PathBuf,
    /// Whether it compiled the programs with this Cargo configuration, and so has every crate they
    /// use from registries too.
    complete: bool,
    /// How many of the checkout's crates it leaves to compile.
    compiles: usize,
    /// Their folders.
    stale: BTreeSet<String>,
    /// Those with files of their own that differ, or that never compiled there.
    changed: usize,
    differing: usize,
    busy: bool,
    ran: Option<SystemTime>,
    /// Whether that counts what was edited there. Without, it leaves this many crates or more.
    sure: bool,
}

impl Source {
    /// The least is the best to copy.
    fn rank(&self) -> impl Ord + use<> {
        (
            !self.complete,
            self.compiles,
            self.changed,
            self.differing,
            self.busy,
            std::cmp::Reverse(self.ran),
        )
    }
}

/// The output this checkout has already, by folders of its crates.
struct Own {
    compiled: BTreeSet<String>,
    /// Those that Cargo compiles again, as far as their files say. A new lockfile may add more.
    stale: BTreeSet<String>,
}

/// The checkout that starts, as it is before anything is copied.
struct New<'a> {
    checkout: &'a Checkout,
    crates: BTreeMap<String, Crate>,
    /// What Cargo compares: the crates' folders, and the workspace's settings.
    inputs: Vec<String>,
    state: State,
    since: SystemTime,
    /// Whether this version of Rust can use incremental data from elsewhere.
    incremental: bool,
}

enum Started {
    Copied,
    /// The output this checkout has stays, until `base` changes.
    Kept,
    /// It stays, but the next build may find one to copy.
    KeptForNow,
}

/// Copies the best output there is, whether or not this checkout has one already.
fn start(checkout: &Checkout, rust: &Rust, target: &Path) -> Result<Started> {
    let since = SystemTime::now();
    let crates = crates(&checkout.root)?;
    let inputs: Vec<String> =
        ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "clippy.toml", ".cargo"]
            .map(String::from)
            .into_iter()
            .chain(crates.keys().cloned())
            .collect();
    let state = state(&checkout.root, &inputs, Edits::Read)?;
    let new = New { checkout, crates, inputs, state, since, incremental: rust.moves_incremental };
    let debug = target.join("debug");
    let own = debug.exists().then(|| new.own(&debug));
    if own.as_ref().is_some_and(|own| own.stale.len() < WORTH_REPLACING) {
        return Ok(Started::Kept);
    }
    let mut sources = new.sources(&rust.version);
    // What Cargo still compiles there counts as out of date, so a no is not final.
    let any_busy = sources.iter().any(|source| source.busy);
    let waiting = Instant::now();
    while let Some(at) = new.best(&mut sources, |_| true) {
        let source = sources.swap_remove(at);
        // It may be gone, when a copy failed after moving it away.
        let replaces = own.as_ref().filter(|_| debug.exists());
        // One that leaves less to compile can still lack what is ready here, where the next has it.
        if replaces.is_some_and(|own| !new.worth_replacing(&debug, own, &source)) {
            continue;
        }
        // It may have started since they were ranked.
        let busy = source.busy || is_busy(&source.target.join("debug"));
        if replaces.is_some() {
            if busy {
                return Ok(Started::KeptForNow);
            }
            // Before the copy, which takes a while.
            if let Err(error) = can_move(target) {
                log!(
                    "a copy of {} would leave less to compile, but {error}",
                    source.root.display()
                );
                return Ok(Started::KeptForNow);
            }
        }
        let wait = if busy {
            let next = new.best(&mut sources, |source| !source.busy).map(|at| &sources[at]);
            next.map_or(WAIT_FOR_ONLY, |next| new.worth_waiting(&source, next))
        } else {
            Duration::ZERO
        };
        let chosen = since.elapsed().unwrap_or_default();
        let copying = Instant::now();
        let seeding = target.join("prewarm-seeding");
        // Left by a process that was killed. Only one runs this at a time.
        let _ = fs::remove_dir_all(&seeding);
        let kept = hold(&source.target.join("debug"), Some(waiting + wait))
            .map_err(Error::from)
            .and_then(|lock| match lock {
                Some(lock) => new.copy(&source, lock, &seeding),
                None => Err("Cargo is still running there".into()),
            });
        if kept.is_err() {
            let _ = fs::remove_dir_all(&seeding);
        }
        match kept {
            Ok((kept, all)) => {
                log!(
                    "started this build from {}, chosen in {:.1}s and copied in {:.1}s: {} to compile, {kept} of {all} files the same",
                    source.root.display(),
                    chosen.as_secs_f32(),
                    copying.elapsed().as_secs_f32(),
                    match source.compiles {
                        1 => "1 crate".into(),
                        count => format!("{count} crates"),
                    },
                );
                return Ok(Started::Copied);
            }
            Err(error) => log!("did not copy {}: {error}", source.root.display()),
        }
        // The next one would fail the same way.
        if debug.exists() {
            return Ok(Started::KeptForNow);
        }
    }
    match debug.exists() {
        true if any_busy => Ok(Started::KeptForNow),
        true => Ok(Started::Kept),
        false => Err("there is none".into()),
    }
}

impl New<'_> {
    /// Every checkout to copy, ranked by what Git last recorded there, which is quick to read.
    fn sources(&self, rust: &str) -> Vec<Source> {
        let Self { checkout, .. } = self;
        let config = cargo_config(&checkout.root);
        let source = |root: &PathBuf| -> Option<Source> {
            let target = path(root, &checkout.config.target_dir);
            let debug = target.join("debug");
            if *root == checkout.root
                || !debug.join(".fingerprint").exists()
                || other_rust(&target, rust)
            {
                return None;
            }
            let mut source = Source {
                complete: built_programs(checkout, &debug) && cargo_config(root) == config,
                compiles: 0,
                stale: BTreeSet::new(),
                changed: 0,
                differing: 0,
                busy: is_busy(&debug),
                ran: None,
                sure: false,
                root: root.clone(),
                target,
            };
            self.compare(&mut source, Edits::Ignore).ok()?;
            Some(source)
        };
        parallel(&checkout.all, READERS, source).into_iter().flatten().collect()
    }

    /// The place of the best source to copy among those that `may` be. It reads what was edited
    /// only in those that lead without it.
    fn best(&self, sources: &mut Vec<Source>, may: impl Fn(&Source) -> bool) -> Option<usize> {
        loop {
            sources.sort_by_key(Source::rank);
            let mut leading: Vec<_> = sources
                .iter_mut()
                .filter(|source| may(source))
                .take(READERS)
                .take_while(|source| !source.sure)
                .collect();
            if leading.is_empty() {
                return sources.iter().position(may);
            }
            thread::scope(|scope| {
                for source in &mut leading {
                    scope.spawn(|| {
                        // Removed meanwhile, or unreadable.
                        if self.compare(source, Edits::Read).is_err() {
                            source.compiles = usize::MAX;
                        }
                        source.sure = true;
                    });
                }
            });
            sources.retain(|source| source.compiles != usize::MAX);
        }
    }

    /// How long the better source is worth waiting for, with this next one to copy right away.
    fn worth_waiting(&self, better: &Source, next: &Source) -> Duration {
        let more = if next.complete != better.complete {
            self.crates.len()
        } else if next.compiles != better.compiles {
            next.compiles.saturating_sub(better.compiles)
        } else {
            next.changed.saturating_sub(better.changed)
        };
        WAIT_PER_CRATE * u32::try_from(more).unwrap_or(u32::MAX)
    }

    fn own(&self, debug: &Path) -> Own {
        let times = compiled(debug, &self.crates);
        let time = |folder: &str| times.get(self.crates[folder].name.as_str());
        let owners = self.owners();
        let mut stale: BTreeSet<&str> = BTreeSet::new();
        for (file, content) in &self.state {
            let owner = owners.get(file.as_str()).copied();
            let Some((owner, at)) = owner.and_then(|owner| Some((owner, time(owner)?))) else {
                continue;
            };
            // A folder's time changes with files outside Git too.
            let is_file = !matches!(content, Content::Folder(_));
            if is_file && modified(&path(&self.checkout.root, file)).map_or(true, |now| now > *at) {
                stale.insert(owner);
            }
        }
        self.with_users(&mut stale);
        stale.retain(|folder| time(folder).is_some());
        Own {
            compiled: self.crates.keys().filter(|folder| time(folder).is_some()).cloned().collect(),
            stale: stale.into_iter().map(String::from).collect(),
        }
    }

    /// Whether a source leaves clearly less to compile than the output this checkout has, of what
    /// that one has compiled.
    fn worth_replacing(&self, debug: &Path, own: &Own, source: &Source) -> bool {
        let units = |debug: &Path| names(&debug.join(".fingerprint"));
        let ours: HashSet<&str> = self.crates.values().map(|krate| krate.name.as_str()).collect();
        let there: HashSet<String> = units(&source.target.join("debug")).into_iter().collect();
        // Crates from registries that only this output has, such as with other features.
        let lost = units(debug)
            .iter()
            .filter(|unit| !ours.contains(without_hash(unit)) && !there.contains(*unit))
            .count();
        let stale: BTreeSet<String> = source.stale.intersection(&own.compiled).cloned().collect();
        source.complete
            // Not for one that compiles what is ready here.
            && stale.is_subset(&own.stale)
            && stale.len() + lost + WORTH_REPLACING <= own.stale.len()
    }

    /// The crate each file is in, the innermost when one is inside another.
    fn owners(&self) -> HashMap<&str, &str> {
        self.state
            .keys()
            .filter_map(|file| {
                let owner = self.crates.keys().rev().filter(|folder| inside(folder, file));
                Some((file.as_str(), owner.max_by_key(|folder| folder.len())?.as_str()))
            })
            .collect()
    }

    /// Adds every crate that uses one of these, as it compiles too.
    fn with_users<'a>(&'a self, changed: &mut BTreeSet<&'a str>) {
        loop {
            let before = changed.len();
            for (folder, krate) in &self.crates {
                let mut uses = krate.uses.iter().chain(&krate.dev_uses);
                if uses.any(|used| changed.contains(used.as_str())) {
                    changed.insert(folder);
                }
            }
            if changed.len() == before {
                break;
            }
        }
    }

    /// Works out how much a source leaves to compile.
    fn compare(&self, source: &mut Source, edits: Edits) -> Result<()> {
        let Self { crates, inputs, state: ours, .. } = self;
        let owners = self.owners();
        let compiled = compiled(&source.target.join("debug"), crates);
        let theirs = state(&source.root, inputs, edits)?;
        let mut changed: BTreeSet<&str> = crates
            .iter()
            .filter(|(_, krate)| !compiled.contains_key(krate.name.as_str()))
            .map(|(folder, _)| folder.as_str())
            .collect();
        let (mut differing, mut everything) = (0, false);
        for (file, content) in ours {
            let owner = owners.get(file.as_str()).copied();
            let compiled = owner.and_then(|owner| compiled.get(crates[owner].name.as_str()));
            // The same now, but was it when it compiled? A folder's time says nothing: it changes
            // with files outside Git too.
            let after = || match (content, compiled) {
                (Content::Blob(_), Some(&compiled)) if edits == Edits::Read => {
                    modified(&path(&source.root, file)).is_ok_and(|at| at <= compiled)
                }
                _ => true,
            };
            if content.same(theirs.get(file)) && after() {
                continue;
            }
            differing += 1;
            match owner {
                Some(owner) => {
                    changed.insert(owner);
                }
                // It changes what Clippy says, never what compiles.
                None => everything |= file != "clippy.toml",
            }
        }
        source.changed = changed.len();
        if everything {
            changed.extend(crates.keys().map(String::as_str));
        }
        self.with_users(&mut changed);
        source.compiles = changed.len();
        source.stale = changed.into_iter().map(String::from).collect();
        source.differing = differing;
        source.ran = compiled.values().max().copied();
        Ok(())
    }

    /// Copies a source, and makes it this checkout's. Returns how many files Cargo will find as they
    /// were when the source compiled them, and how many there are.
    fn copy(&self, source: &Source, lock: File, seeding: &Path) -> Result<(usize, usize)> {
        let Self { checkout, crates, inputs, .. } = self;
        let mut ours = self.state.clone();
        let (copied, theirs) = thread::scope(|scope| {
            let theirs = scope.spawn(|| state(&source.root, inputs, Edits::Read));
            (copy_output(checkout, &source.target, seeding, self.incremental), theirs.join())
        });
        copied?;
        drop(lock);
        let mut theirs = theirs.map_err(|_| "listing its files failed")??;

        let output = format!("{}/debug", checkout.config.target_dir);
        let paths = rewrite::Paths::new(&source.root, &checkout.root, &output);
        let build = seeding.join("debug/build");
        let names_in_build = names(&build);
        parallel(&names_in_build, COPIERS, |unit| -> io::Result<()> {
            for name in ["output", "root-output"] {
                let file = build.join(unit).join(name);
                if file.exists() {
                    rewrite::file(&paths, &file)?;
                }
            }
            let out = build.join(unit).join("out");
            if out.exists() { rewrite::folder(&paths, &out) } else { Ok(()) }
        })
        .into_iter()
        .collect::<io::Result<()>>()?;
        for name in &checkout.config.copy {
            let folder = seeding.join(name);
            if folder.exists() {
                rewrite::folder(&paths, &folder)?;
            }
        }

        // Files that crates read outside every crate need the source's times too.
        let folders: HashMap<&str, &str> =
            crates.iter().map(|(folder, krate)| (krate.name.as_str(), folder.as_str())).collect();
        let fingerprints = seeding.join("debug/.fingerprint");
        let top = names(&checkout.root);
        let units: Vec<_> = names(&fingerprints)
            .into_iter()
            .filter_map(|unit| Some((*folders.get(without_hash(&unit))?, fingerprints.join(&unit))))
            .collect();
        let mut read = BTreeSet::new();
        for files in parallel(&units, COPIERS, |(folder, unit)| -> io::Result<_> {
            let mut read = Vec::new();
            for name in names(unit).iter().filter(|name| name.starts_with("dep-")) {
                let file = unit.join(name);
                rewrite::dep_info(&file, &checkout.root, &top)?;
                read.extend(rewrite::read_files(&fs::read(&file)?, &checkout.root, folder));
            }
            Ok(read)
        }) {
            read.extend(files?);
        }
        let outside: Vec<String> = read
            .into_iter()
            .filter(|file| !ours.contains_key(file) || !theirs.contains_key(file))
            .collect();
        if !outside.is_empty() {
            ours.extend(state(&checkout.root, &outside, Edits::Read)?);
            theirs.extend(state(&source.root, &outside, Edits::Read)?);
        }
        // With what crates read that Git ignores.
        let watched: BTreeSet<String> = watched(&build, &checkout.root, &folders)
            .into_iter()
            .chain(outside)
            .filter(|file| !ours.contains_key(file))
            .collect();

        let target = checkout.target_dir();
        // Before the times change: the one it replaces would take a changed file for an old one.
        if target.join("debug").exists() {
            move_away(&target)?;
        }
        // Before the output is in its place, so no Cargo here sees it with other times.
        let mut kept = 0;
        for (file, content) in &ours {
            let same = content.same(theirs.get(file));
            kept += usize::from(self.set_time(source, file, same));
        }
        for file in &watched {
            // Not all in Git, such as what an install wrote.
            let read = |root: &Path| fs::read(path(root, file));
            let Ok(here) = read(&checkout.root) else {
                continue;
            };
            let same = read(&source.root).is_ok_and(|there| there == here);
            kept += usize::from(self.set_time(source, file, same));
        }

        // Before `debug`, whose presence says the rest is there.
        for name in checkout.config.copy.iter().map(String::as_str).chain([RUSTC_INFO]) {
            let (from, to) = (seeding.join(name), target.join(name));
            if from.is_dir() {
                let _ = fs::remove_dir_all(&to);
            }
            if from.exists() {
                fs::rename(&from, &to)?;
            }
        }
        fs::rename(seeding.join("debug"), target.join("debug"))?;
        let _ = fs::remove_dir_all(seeding);
        Ok((kept, ours.len() + watched.len()))
    }

    /// Cargo compiles a crate when a file it read is newer than its build, and the copy is as old as
    /// the source. So a file that is the same there gets its time from there. Any other, or one written
    /// since this started, gets the time now: it may be older than the source's build. True when it kept
    /// the source's.
    fn set_time(&self, source: &Source, file: &str, same: bool) -> bool {
        let here = path(&self.checkout.root, file);
        let there = modified(&path(&source.root, file));
        let edited = modified(&here).map_or(true, |at| at > self.since);
        match there {
            Ok(at) if same && !edited => set_modified(&here, at).is_ok(),
            // Removed meanwhile, here or there. Cargo then finds it missing or new.
            _ => {
                let _ = set_modified(&here, SystemTime::now());
                false
            }
        }
    }
}

/// When each crate last compiled in a build output, by name.
fn compiled(debug: &Path, crates: &BTreeMap<String, Crate>) -> HashMap<String, SystemTime> {
    let ours: HashSet<&str> = crates.values().map(|krate| krate.name.as_str()).collect();
    let fingerprints = debug.join(".fingerprint");
    let mut compiled = HashMap::new();
    for unit in names(&fingerprints) {
        let name = without_hash(&unit);
        if !ours.contains(name) {
            continue;
        }
        // Cargo writes it as it starts to compile, and compares the sources with that moment.
        if let Ok(at) = modified(&fingerprints.join(&unit).join("invoked.timestamp")) {
            let latest = compiled.entry(name.to_owned()).or_insert(at);
            *latest = at.max(*latest);
        }
    }
    compiled
}

/// What Cargo is told in each folder above the checkout and in it. Cargo merges them, and flags in
/// one, such as for the linker, make every crate another build.
fn cargo_config(root: &Path) -> Vec<String> {
    root.ancestors()
        .filter_map(|folder| {
            let read = |name| fs::read_to_string(folder.join(".cargo").join(name)).ok();
            read("config.toml").or_else(|| read("config"))
        })
        .collect()
}

/// Whether the programs compiled there, or where it was copied from. Found in `deps`, which a copy
/// brings: a checkout that then only ran tests still has every crate they use.
fn built_programs(checkout: &Checkout, debug: &Path) -> bool {
    let Some(programs) = &checkout.config.programs else {
        return true;
    };
    let deps = names(&debug.join("deps"));
    programs.bins.iter().all(|bin| {
        let name = bin.replace('-', "_");
        deps.iter().any(|file| {
            if cfg!(windows) {
                // With a hash it is the program's tests.
                file.strip_suffix(".exe") == Some(&name)
            } else {
                *file != name && without_hash(file) == name
            }
        })
    })
}

fn copy_output(checkout: &Checkout, from: &Path, to: &Path, incremental: bool) -> Result<()> {
    let mut copies = Vec::new();
    fs::create_dir_all(to)?;
    let configured = checkout.config.copy.iter().map(String::as_str);
    for folder in CARGO_FOLDERS.into_iter().chain(configured) {
        let (from, to) = (from.join(folder), to.join(folder));
        if !from.exists() {
            continue;
        }
        fs::create_dir_all(&to)?;
        copies.extend(names(&from).into_iter().map(|name| (from.join(&name), to.join(&name))));
    }
    let sessions = if incremental { newest_sessions(&from.join(INCREMENTAL)) } else { Vec::new() };
    let incremental = from.join(INCREMENTAL);
    for (folder, session) in sessions {
        let to = to.join(INCREMENTAL).join(&folder);
        fs::create_dir_all(&to)?;
        // rustc deletes a session without a lock file, named by all but its last part.
        if let Some((lock, _)) = session.rsplit_once('-') {
            fs::write(to.join(format!("{lock}.lock")), "")?;
        }
        copies.push((incremental.join(&folder).join(&session), to.join(session)));
    }
    copies.push((from.join(RUSTC_INFO), to.join(RUSTC_INFO)));
    // By file, or one thread is left with a large crate's folder while the others wait.
    let mut found = Vec::new();
    for files in parallel(&copies, COPIERS, |(from, to)| {
        unless_gone(fs::symlink_metadata(from).and_then(|about| files(from, to, about)))
    }) {
        found.extend(files?);
    }
    parallel(&found, COPIERS, |file| unless_gone(copy_file(file)))
        .into_iter()
        .collect::<io::Result<()>>()?;
    Ok(())
}

/// The last compile rustc finished in each folder (`<crate>-<hash>`), for each crate's newest.
fn newest_sessions(incremental: &Path) -> Vec<(String, String)> {
    let mut sessions: Vec<_> = names(incremental)
        .into_iter()
        .filter_map(|folder| {
            // `s-<when, in base 36>-<random>-<hash, or "working" until it is done>`
            let done = |name: &String| {
                let parts: Vec<_> = name.split('-').collect();
                matches!(parts[..], ["s", _, _, end] if end != "working")
            };
            let session = names(&incremental.join(&folder)).into_iter().rfind(done)?;
            Some((folder, session))
        })
        .collect();
    sessions.sort_by(|(_, left), (_, right)| right.cmp(left));
    let mut taken: HashMap<String, usize> = HashMap::new();
    sessions.retain(|(folder, _)| {
        let name = folder.rsplit_once('-').map_or(folder.as_str(), |(name, _)| name);
        let count = taken.entry(name.to_owned()).or_default();
        *count += 1;
        *count <= INCREMENTAL_KINDS
    });
    sessions
}

struct Copy {
    from: PathBuf,
    to: PathBuf,
    about: fs::Metadata,
}

/// The files in a file or folder, once the folders to put them in are there.
fn files(from: &Path, to: &Path, about: fs::Metadata) -> io::Result<Vec<Copy>> {
    let name = from.file_name().unwrap_or_default().to_string_lossy();
    // What a compiler that was killed left behind.
    if name.starts_with(".tmp") || name.starts_with("rmeta") {
        return Ok(Vec::new());
    }
    if about.is_file() {
        return Ok(vec![Copy { from: from.into(), to: to.into(), about }]);
    }
    let mut found = Vec::new();
    if about.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            // Read with the folder on Windows, so this asks the disk nothing.
            let to = to.join(entry.file_name());
            found.extend(unless_gone(
                entry.metadata().and_then(|about| files(&entry.path(), &to, about)),
            )?);
        }
    }
    Ok(found)
}

/// Copies a file with its times.
fn copy_file(Copy { from, to, about }: &Copy) -> io::Result<()> {
    // Windows' own copy shares a large file's blocks, but takes over twice as long as this for a
    // small one.
    if cfg!(windows) && about.len() < SMALL {
        fs::write(to, fs::read(from)?)?;
        return set_modified(to, about.modified()?);
    }
    fs::copy(from, to)?;
    if cfg!(windows) { Ok(()) } else { set_modified(to, about.modified()?) }
}

/// Something other than Cargo may remove a file meanwhile.
fn unless_gone<T: Default>(done: io::Result<T>) -> io::Result<T> {
    match done {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        done => done,
    }
}

/// The files that the crates' build scripts told Cargo to watch, by path from the checkout.
pub fn watched(build: &Path, root: &Path, folders: &HashMap<&str, &str>) -> BTreeSet<String> {
    let mut watched = BTreeSet::new();
    for unit in names(build) {
        let Some(folder) = folders.get(without_hash(&unit)) else {
            continue;
        };
        let output = fs::read_to_string(build.join(&unit).join("output")).unwrap_or_default();
        for line in output.lines() {
            let file = ["cargo:", "cargo::"]
                .iter()
                .find_map(|start| line.strip_prefix(start)?.strip_prefix("rerun-if-changed="));
            if let Some(file) = file {
                // From the crate's folder, or in full.
                let file = within(root, &plain(&path(root, folder).join(file)));
                watched.extend(file.filter(|file| !file.is_empty()));
            }
        }
    }
    watched
}
