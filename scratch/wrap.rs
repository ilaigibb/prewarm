//! RUSTC_WRAPPER: profiles each of our crates, into PROF/<crate>[-test], and logs how long rustc took.
use std::{env, fs, io::Write, process::{Command, exit}, time::Instant};
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let name = args.iter().position(|a| a == "--crate-name").map(|i| args[i + 1].clone()).unwrap_or_default();
    let mut c = Command::new(&args[0]);
    c.args(&args[1..]);
    let Some(prof) = env::var("PROF").ok().filter(|_| args.iter().any(|a| a.starts_with("incremental="))) else { exit(c.status().unwrap().code().unwrap_or(1)) };
    let full = format!("{name}{}", if args.iter().any(|a| a == "--test") { "-test" } else { "" });
    let dir = format!("{prof}/{full}");
    fs::create_dir_all(&dir).unwrap();
    c.arg(format!("-Zself-profile={dir}")).env("RUSTC_BOOTSTRAP", "1");
    if name == "engine" { c.args(["-Zunstable-options", "--jobs-frontend=4"]); }
    let start = Instant::now();
    let code = c.status().unwrap().code().unwrap_or(1);
    writeln!(fs::OpenOptions::new().create(true).append(true).open(format!("{prof}/log")).unwrap(), "{full} {:.1}", start.elapsed().as_secs_f32()).unwrap();
    exit(code)
}
