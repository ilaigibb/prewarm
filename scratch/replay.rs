//! As RUSTC_WRAPPER: saves how Cargo calls rustc for `engine` (EXP_DIR/lib.txt and test.txt).
//! As `replay <saved> [flags]`: runs that call alone and prints one JSON line. EXP_RUSTC: which compiler. EXP_INC: the
//! incremental folder. EXP_OUT: where the output goes. EXP_JOBS: how many job slots. EXP_SAID: keeps what it printed.
use std::{env, ffi::c_void, fs, io::{BufRead, BufReader}, os::windows::io::AsRawHandle, process::*, time::Instant};
#[repr(C)] #[derive(Default)] struct Mem { cb: u32, faults: u32, peak_ws: usize, ws: usize, a: usize, b: usize, c: usize, d: usize, page: usize, peak_page: usize }
#[link(name = "kernel32")] unsafe extern "system" {
    fn K32GetProcessMemoryInfo(h: *mut c_void, m: *mut Mem, n: u32) -> i32;
    fn CreateSemaphoreA(a: *const u8, now: i32, most: i32, name: *const u8) -> *mut c_void;
    fn GetProcessTimes(h: *mut c_void, made: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
}
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args[0] == "replay" { return replay(&args[1..]) }
    if args.windows(2).any(|a| a[0] == "--crate-name" && a[1] == "engine") {
        let file = format!("{}/{}.txt", env::var("EXP_DIR").unwrap(), if args.iter().any(|a| a == "--test") { "test" } else { "lib" });
        let vars: Vec<String> = env::vars_os().filter_map(|(k, v)| Some(format!("{}={}", k.to_str()?, v.to_str()?))).collect();
        fs::write(file, [env::current_dir().unwrap().to_str().unwrap().to_owned(), args.join("\u{1}"), vars.join("\u{1}")].join("\u{2}")).unwrap();
    }
    exit(Command::new(&args[0]).args(&args[1..]).status().unwrap().code().unwrap_or(1))
}
fn replay(given: &[String]) {
    let saved = fs::read_to_string(&given[0]).unwrap();
    let parts: Vec<&str> = saved.split('\u{2}').collect();
    let args: Vec<&str> = parts[1].split('\u{1}').collect();
    let (inc, out) = (env::var("EXP_INC").unwrap(), env::var("EXP_OUT").unwrap());
    let mut c = Command::new(env::var("EXP_RUSTC").unwrap_or(args[0].into()));
    c.current_dir(parts[0]);
    for (i, a) in args.iter().enumerate().skip(1) {
        if a.starts_with("incremental=") { c.arg(format!("incremental={inc}")); } else if args[i - 1] == "--out-dir" { c.arg(&out); } else { c.arg(a); }
    }
    c.args(&given[1..]).env_clear().envs(parts[2].split('\u{1}').filter_map(|v| v.split_once('=')).filter(|v| !v.0.is_empty()));
    let (name, jobs) = (format!("exp_jobs_{}", id()), env::var("EXP_JOBS").unwrap().parse::<i32>().unwrap());
    let n = format!("{name}\0"); assert!(!unsafe { CreateSemaphoreA(std::ptr::null(), jobs - 1, jobs - 1, n.as_ptr()) }.is_null());
    for v in ["CARGO_MAKEFLAGS", "MAKEFLAGS", "MFLAGS"] { c.env_remove(v); }
    for (k, v) in env::vars() { if k == "TMP" || k == "TEMP" || k.starts_with("RUSTC_MEM") || k.starts_with("RUSTC_PAR") || k.starts_with("RUSTC_FRONT") || k.starts_with("MIMALLOC") { c.env(k, v); } }
    c.env("CARGO_MAKEFLAGS", format!("-j{jobs} --jobserver-fds={name} --jobserver-auth={name}"));
    c.env("RUSTC_BOOTSTRAP", "1").stderr(Stdio::piped()).stdout(env::var("EXP_STDOUT").map_or_else(|_| Stdio::null(), |file| fs::File::create(file).unwrap().into()));
    let t = Instant::now(); let mut child = c.spawn().unwrap();
    let (mut front, mut said) = (0.0, vec![]);
    for line in BufReader::new(child.stderr.take().unwrap()).lines().map_while(Result::ok) {
        if line.contains("\"emit\":\"metadata\"") { front = t.elapsed().as_secs_f32() } else { said.push(format!("{:.2} {line}", t.elapsed().as_secs_f32())) }
    }
    let status = child.wait().unwrap(); let total = t.elapsed().as_secs_f32();
    let mut m = Mem { cb: size_of::<Mem>() as u32, ..Default::default() }; let (mut a, mut b, mut kernel, mut user) = (0, 0, 0, 0);
    unsafe { K32GetProcessMemoryInfo(child.as_raw_handle() as _, &mut m, m.cb); GetProcessTimes(child.as_raw_handle() as _, &mut a, &mut b, &mut kernel, &mut user) };
    println!("{{\"front\":{front:.1},\"total\":{total:.2},\"cpu\":{:.1},\"kernel\":{:.1},\"commit\":{:.3},\"ram\":{:.3},\"ok\":{}}}", (kernel + user) as f64 / 1e7, kernel as f64 / 1e7, m.peak_page as f64 / 1e9, m.peak_ws as f64 / 1e9, status.success());
    if let Ok(file) = env::var("EXP_SAID") { fs::write(file, said.join("\n")).unwrap() }
    if !status.success() { eprintln!("FAILED\n{}", said.join("\n").chars().take(4000).collect::<String>()) }
    exit(status.code().unwrap_or(1));
}
