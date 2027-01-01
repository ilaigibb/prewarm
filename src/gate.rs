//! Huge crates take turns across the computer. Several large compiles at once can need more memory
//! than there is, and then each takes many times as long. `PREWARM_GATE` turns this on.

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use jobserver::Client;
use serde::Deserialize;

use crate::util::{Result, lock_file, names};

/// A folder that every build on the computer shares, with a `gate.json`.
pub const FOLDER: &str = "PREWARM_GATE";
/// How often a crate looks whether its turn came.
const LOOK: Duration = Duration::from_millis(200);
/// When nothing ahead has finished for this long, something is stuck, and waiting would not help.
const STUCK: Duration = Duration::from_secs(20 * 60);

/// `gate.json`. What is in neither list is small, and never waits.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    /// How many MB the huge crates that compile together may need. One alone may always compile.
    limit: u64,
    /// What each needs: `engine`, `engine test` for its tests, and either with ` check` behind it
    /// when it makes no machine code.
    crates: BTreeMap<String, u64>,
}

pub fn read(folder: &Path) -> Result<Gate> {
    let file = folder.join("gate.json");
    let wrong = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    let text = fs::read(&file).map_err(|error| wrong(&error))?;
    Ok(serde_json::from_slice(&text).map_err(|error| wrong(&error))?)
}

/// A place in the queue, which ends with the process however that ends: a ticket counts only while
/// its file is locked.
pub struct Turn {
    _lock: File,
    ticket: PathBuf,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.ticket);
    }
}

/// Waits until this compile may start. It may also start when the gate does not work.
///
/// Nothing can wait in a circle: a compile takes one turn, before rustc starts, and rustc never
/// needs a crate that has not finished. Cargo starts it only once it can read all it uses.
pub fn turn(args: &[String], rustc: &mut Command) -> Option<Turn> {
    let folder = PathBuf::from(env::var_os(FOLDER)?);
    // prewarm said so before it started Cargo, when the file is wrong. Cargo would save a line from
    // here and repeat it in every build until the crate compiles again.
    let gate = read(&folder).ok()?;
    let needs = *gate.crates.get(&name(args)?)?;
    let turn = take(&folder.join("turns"), needs).ok()?;
    let mut ahead = turn.ahead();
    if may_start(&ahead, needs, gate.limit) {
        return Some(turn);
    }
    // Cargo counts this process as one of its jobs. While it waits, another crate can have that, and
    // the compile it waits for can use more threads.
    // SAFETY: this process has used none of Cargo's file descriptors.
    let jobs = unsafe { Client::from_env() }.filter(|jobs| jobs.release_raw().is_ok());
    let mut since = Instant::now();
    while !may_start(&ahead, needs, gate.limit) && since.elapsed() < STUCK {
        thread::sleep(LOOK);
        let now = turn.ahead();
        if now.len() != ahead.len() {
            since = Instant::now();
        }
        ahead = now;
    }
    if let Some(jobs) = jobs {
        jobs.configure(rustc);
        // It would hold up everyone to wait for the job here, so Cargo runs one more until then.
        thread::spawn(move || jobs.acquire_raw());
    }
    Some(turn)
}

/// As `gate.json` has it.
fn name(args: &[String]) -> Option<String> {
    let after = |flag: &str| args.iter().skip_while(|arg| *arg != flag).nth(1);
    let mut name = after("--crate-name")?.clone();
    if args.iter().any(|arg| arg == "--test") {
        name += " test";
    }
    let emit = args.iter().find_map(|arg| arg.strip_prefix("--emit="));
    if !emit.is_some_and(|emit| emit.contains("link")) {
        name += " check";
    }
    Some(name)
}

/// What the compiles ahead need, by ticket. Those that wait count too, so nobody is overtaken.
fn may_start(ahead: &[u64], needs: u64, limit: u64) -> bool {
    ahead.is_empty() || ahead.iter().sum::<u64>() + needs <= limit
}

fn take(turns: &Path, needs: u64) -> io::Result<Turn> {
    fs::create_dir_all(turns)?;
    // Held only for the next lines, so that a ticket is locked before anyone with a later one looks.
    let order = lock_file(&turns.join("order.lock"))?;
    let started = Instant::now();
    while let Err(error) = order.try_lock() {
        match error {
            TryLockError::WouldBlock if started.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(5));
            }
            _ => return Err(error.into()),
        }
    }
    let last = names(turns).iter().filter_map(|name| parse(name)).map(|(number, _)| number).max();
    let ticket = turns.join(format!("{}-{needs}", last.unwrap_or(0) + 1));
    let lock = OpenOptions::new().write(true).create_new(true).open(&ticket)?;
    let turn = Turn { _lock: lock, ticket };
    turn._lock.try_lock()?;
    Ok(turn)
}

/// A ticket's number, and the MB it stands for.
fn parse(name: &str) -> Option<(u64, u64)> {
    let (number, needs) = name.split_once('-')?;
    Some((number.parse().ok()?, needs.parse().ok()?))
}

impl Turn {
    /// What each compile with an earlier ticket needs.
    fn ahead(&self) -> Vec<u64> {
        let (Some(turns), Some(own)) = (self.ticket.parent(), self.ticket.file_name()) else {
            return Vec::new();
        };
        let own = own.to_str().and_then(parse);
        let earlier = |name: &String| {
            let (number, needs) = parse(name)?;
            if number >= own?.0 {
                return None;
            }
            let ticket = turns.join(name);
            match File::open(&ticket).map(|file| file.try_lock_shared()) {
                // Its process was killed.
                Ok(Ok(())) => {
                    let _ = fs::remove_file(ticket);
                    None
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                _ => Some(needs),
            }
        };
        names(turns).iter().filter_map(earlier).collect()
    }
}
