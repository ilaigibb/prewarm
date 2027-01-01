//! A new Git worktree starts from what another one compiled, so only what differs compiles.

mod cargo;
mod checkout;
mod commands;
mod config;
mod crates;
mod download;
mod gate;
mod programs;
mod rewrite;
mod seed;
mod timings;
mod util;
mod wrapper;

use std::{
    env,
    ffi::OsString,
    path::PathBuf,
    process::{ExitCode, Stdio},
};

use checkout::Checkout;
use serde_json::json;
use util::Result;

const HELP: &str = "\
prewarm starts a new Git worktree's Cargo build from another worktree's.

  prewarm cargo <args...>      run Cargo in this checkout
  prewarm test <crate...>      run these crates' tests, unless they passed with the same inputs
  prewarm check [crate...]     check the programs, these crates and their tests
  prewarm clippy [crate...]    run Clippy on these crates or all, with warnings as errors
  prewarm build                build the programs and print the folder they are in
  prewarm fetch                the same, but only download what CI built
  prewarm key                  print the programs' key and CI's name for them, as JSON
  prewarm inputs [crate...]    print what goes into the programs or these crates, as JSON
  prewarm seed                 only start this checkout's build output

Settings are in prewarm.toml, at the top of the checkout.";

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if wrapper::is_compile(&args) {
        return wrapper::compile(&args);
    }
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("[prewarm] {error}");
            ExitCode::FAILURE
        }
    }
}

/// Whether what was asked for succeeded.
fn run(args: &[OsString]) -> Result<bool> {
    let (command, args) = match args.split_first() {
        Some((command, args)) => (command.to_str().unwrap_or_default(), args),
        None => ("help", args),
    };
    if matches!(command, "help" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(true);
    }
    let names = || -> Result<Vec<String>> {
        args.iter()
            .map(|arg| match arg.to_str() {
                Some(name) if !name.starts_with('-') => Ok(name.to_owned()),
                _ => Err(format!("prewarm {command} takes crates, not {}", arg.display()).into()),
            })
            .collect()
    };
    let checkout = Checkout::find(&env::current_dir()?)?;
    match command {
        "cargo" => Ok(cargo::cargo(&checkout, args, None, Stdio::inherit())?.ok),
        "seed" => {
            if let Some(rust) = wrapper::rust(&checkout, None) {
                seed::seed(&checkout, &rust)?;
            }
            Ok(true)
        }
        "test" => commands::test(&checkout, &names()?),
        "check" => commands::check(&checkout, &names()?),
        "clippy" => commands::clippy(&checkout, &names()?),
        "build" => Ok(print_folder(programs::build(&checkout)?)),
        "fetch" => Ok(print_folder(programs::fetch(&checkout)?)),
        "key" => {
            let key = programs::program_key(&checkout)?;
            println!("{}", json!({ "artifact": programs::artifact(&key), "key": key }));
            Ok(true)
        }
        "inputs" => {
            let crates = crates::crates(&checkout.root)?;
            let mut chosen = names()?;
            if chosen.is_empty() {
                chosen.clone_from(&programs::programs(&checkout)?.packages);
            }
            println!("{}", json!(programs::inputs(&checkout, &crates, &chosen, true)));
            Ok(true)
        }
        _ => Err(format!("there is no command {command}\n\n{HELP}").into()),
    }
}

fn print_folder(folder: Option<PathBuf>) -> bool {
    if let Some(folder) = &folder {
        println!("{}", folder.display());
    }
    folder.is_some()
}
