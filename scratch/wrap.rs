//! RUSTC_WRAPPER: profiles each of our crates, into PROF/<crate>[-test], and logs how long rustc took.
use std::{env, fs, io::Write, process::{Command, exit}, time::Instant};
#[repr(C)]
#[derive(Default)]
struct Memory { size: u32, faults: u32, peak_ram: usize, ram: usize, a: usize, b: usize, c: usize, d: usize, commit: usize, peak_commit: usize }
#[link(name = "kernel32")]
unsafe extern "system" { fn K32GetProcessMemoryInfo(process: *mut std::ffi::c_void, memory: *mut Memory, size: u32) -> i32; }
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let name = args.iter().position(|a| a == "--crate-name").map(|i| args[i + 1].clone()).unwrap_or_default();
    let mut c = Command::new(&args[0]);
    c.args(&args[1..]);
    let Some(prof) = env::var("PROF").ok().filter(|_| args.iter().any(|a| a.starts_with("incremental="))) else { exit(c.status().unwrap().code().unwrap_or(1)) };
    let full = format!("{name}{}", if args.iter().any(|a| a == "--test") { "-test" } else { "" });
    let dir = format!("{prof}/{full}");
    fs::create_dir_all(&dir).unwrap();
    c.arg(format!("-Zself-profile={dir}")).arg("-Ztime-passes").env("RUSTC_BOOTSTRAP", "1");
    c.args(env::var("MORE").unwrap_or_default().split_whitespace()).stderr(std::process::Stdio::piped());
    if name == "engine" { c.args(["-Zunstable-options", "--jobs-frontend=4"]); }
    let start = Instant::now();
    let mut child = c.spawn().unwrap();
    let mut passes = fs::File::create(format!("{dir}/passes")).unwrap();
    for line in std::io::BufRead::lines(std::io::BufReader::new(child.stderr.take().unwrap())).map_while(Result::ok) {
        if line.starts_with("time:") { writeln!(passes, "{line}").unwrap() } else { eprintln!("{line}") }
    }
    let code = child.wait().unwrap().code().unwrap_or(1);
    let mut memory = Memory::default();
    unsafe { K32GetProcessMemoryInfo(std::os::windows::io::AsRawHandle::as_raw_handle(&child), &mut memory, size_of::<Memory>() as u32) };
    writeln!(fs::OpenOptions::new().create(true).append(true).open(format!("{prof}/log")).unwrap(), "{full} {:.1} {} {}", start.elapsed().as_secs_f32(), memory.peak_ram >> 20, memory.peak_commit >> 20).unwrap();
    exit(code)
}
