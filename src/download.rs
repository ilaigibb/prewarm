//! Programs that a GitHub workflow built and uploaded. They run on this computer, so only a run of
//! the settings' workflow counts, in this repository, that someone with write access started, for
//! a commit this checkout or the main branch has. That code runs here anyway.

use std::{
    fs::{self, File},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::{checkout::Checkout, config::Programs, util::Result};

#[derive(Deserialize)]
struct Artifacts {
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    id: u64,
    expired: bool,
    workflow_run: Option<Origin>,
}

#[derive(Deserialize)]
struct Origin {
    id: u64,
    repository_id: u64,
    head_repository_id: u64,
}

/// The artifact names its run's branch, but that can be a tag's or a pull request's.
#[derive(Deserialize)]
struct Run {
    event: String,
    head_sha: String,
    path: String,
}

/// Puts what the artifact holds in `folder`. False when CI has none, or `gh` is missing, signed
/// out or offline.
pub fn download(
    checkout: &Checkout,
    programs: &Programs,
    workflow: &str,
    name: &str,
    folder: &Path,
) -> Result<bool> {
    let ask = |path: String| -> Option<Vec<u8>> {
        let mut gh = Command::new("gh");
        gh.args(["api", &format!("repos/{{owner}}/{{repo}}/actions/{path}")])
            .current_dir(&checkout.root);
        output(&mut gh, Duration::from_secs(30), folder)
    };
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder)?;
    let Some(listed) = ask(format!("artifacts?name={name}&per_page=100")) else {
        return Ok(false);
    };
    let has = |commit: &str, branch: &str| {
        let mut git = Command::new("git");
        git.args(["merge-base", "--is-ancestor", commit, branch]).current_dir(&checkout.root);
        git.stderr(Stdio::null()).status().is_ok_and(|status| status.success())
    };
    let trusted = |artifact: &Artifact| -> bool {
        let Some(origin) = artifact.workflow_run.as_ref() else {
            return false;
        };
        if artifact.expired || origin.head_repository_id != origin.repository_id {
            return false;
        }
        let run = ask(format!("runs/{}", origin.id));
        let Some(run) = run.and_then(|run| serde_json::from_slice::<Run>(&run).ok()) else {
            return false;
        };
        run.path == workflow
            && (run.event == "push" || run.event == "workflow_dispatch")
            && (has(&run.head_sha, &format!("origin/{}", programs.branch))
                || has(&run.head_sha, "HEAD"))
    };
    let artifacts: Artifacts = serde_json::from_slice(&listed)?;
    let Some(artifact) = artifacts.artifacts.iter().find(|artifact| trusted(artifact)) else {
        return Ok(false);
    };
    let archive = folder.join("programs.zip");
    let mut gh = Command::new("gh");
    gh.args(["api", &format!("repos/{{owner}}/{{repo}}/actions/artifacts/{}/zip", artifact.id)])
        .current_dir(&checkout.root)
        .stdout(File::create(&archive)?);
    if !finishes(&mut gh, Duration::from_secs(5 * 60)) {
        return Ok(false);
    }
    // Windows' own `tar` reads zip archives. The one Git brings does not.
    let mut unpack = if cfg!(windows) {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut tar = Command::new(Path::new(&windows).join(r"System32\tar.exe"));
        tar.arg("-xf").arg(&archive).arg("-C").arg(folder);
        tar
    } else {
        let mut unzip = Command::new("unzip");
        unzip.arg("-q").arg(&archive).arg("-d").arg(folder);
        unzip
    };
    let unpacked = finishes(&mut unpack, Duration::from_secs(60));
    fs::remove_file(archive)?;
    Ok(unpacked)
}

/// What a command prints, through a file in `folder` so that a long answer never blocks it.
fn output(command: &mut Command, limit: Duration, folder: &Path) -> Option<Vec<u8>> {
    let answer = folder.join("answer.json");
    command.stdout(File::create(&answer).ok()?);
    let done = finishes(command, limit);
    let said = fs::read(&answer).ok();
    let _ = fs::remove_file(answer);
    said.filter(|_| done)
}

/// Whether a command succeeds within the limit. It is stopped after that.
fn finishes(command: &mut Command, limit: Duration) -> bool {
    let started = Instant::now();
    let Ok(mut child) = command.stdin(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < limit => thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}
