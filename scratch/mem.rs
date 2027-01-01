//! `mem run <log> <command...>` runs a command and logs, ten times a second, what it and everything it starts commit.
//! As RUSTC_WRAPPER with MEM_LOG it logs which process compiles what, and for our big crates when each pass ended.
//! Lines: S ms commitMB ramMB pid:MB.. | B ms pid crate | P ms pid seconds pass | X ms pid seconds peakMB | N pid program | E seconds cpuSeconds status
use std::{collections::HashSet, env, ffi::c_void, fs, io::{BufRead, BufReader, Write}, mem, os::windows::io::AsRawHandle, process::{exit, Command, Stdio}, ptr, thread, time::{Duration, Instant, SystemTime}};
type Handle = *mut c_void;
#[repr(C)] #[derive(Default)] struct Accounting { user: i64, kernel: i64, period_user: i64, period_kernel: i64, faults: u32, total: u32, active: u32, terminated: u32 }
#[repr(C)] struct Pids { assigned: u32, listed: u32, ids: [usize; 1024] }
#[repr(C)] #[derive(Default)] struct Memory { size: u32, faults: u32, peak_ram: usize, ram: usize, a: usize, b: usize, c: usize, d: usize, commit: usize, peak_commit: usize }
#[link(name = "kernel32")] unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> Handle;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn QueryInformationJobObject(job: Handle, class: i32, info: *mut c_void, len: u32, written: *mut u32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn K32GetProcessMemoryInfo(process: Handle, info: *mut Memory, len: u32) -> i32;
    fn QueryFullProcessImageNameW(process: Handle, flags: u32, name: *mut u16, len: *mut u32) -> i32;
}
const MB: usize = 1 << 20;
fn now() -> u128 { SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis() }
fn log(file: &str, line: String) { fs::OpenOptions::new().create(true).append(true).open(file).unwrap().write_all(format!("{line}\n").as_bytes()).unwrap() }
fn memory(process: Handle) -> Memory {
    let mut used = Memory::default();
    unsafe { K32GetProcessMemoryInfo(process, &mut used, mem::size_of::<Memory>() as u32) };
    used
}
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args[0] == "run" { watch(&args[1], &args[2..]) } else { wrap(&args) }
}
fn watch(file: &str, command: &[String]) {
    let (start, me) = (Instant::now(), std::process::id());
    unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        assert!(!job.is_null() && AssignProcessToJobObject(job, GetCurrentProcess()) != 0, "no job");
        let mut child = Command::new(&command[0]).args(&command[1..]).env("MEM_LOG", file).spawn().unwrap();
        let mut named = HashSet::new();
        loop {
            let done = child.try_wait().unwrap();
            let mut pids: Pids = mem::zeroed();
            QueryInformationJobObject(job, 3, &mut pids as *mut _ as _, mem::size_of::<Pids>() as u32, ptr::null_mut());
            let (mut commit, mut ram, mut each) = (0, 0, String::new());
            for &pid in &pids.ids[..(pids.listed as usize).min(1024)] {
                if pid as u32 == me { continue }
                let process = OpenProcess(0x1000, 0, pid as u32);
                if process.is_null() { continue }
                let used = memory(process);
                commit += used.commit; ram += used.ram;
                if used.commit > 100 * MB {
                    each += &format!(" {pid}:{}", used.commit / MB);
                    if named.insert(pid) {
                        let (mut name, mut len) = ([0u16; 512], 512);
                        QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut len);
                        log(file, format!("N {pid} {}", String::from_utf16_lossy(&name[..len as usize]).rsplit('\\').next().unwrap()));
                    }
                }
                CloseHandle(process);
            }
            log(file, format!("S {} {} {}{each}", now(), commit / MB, ram / MB));
            if let Some(status) = done {
                let mut time = Accounting::default();
                QueryInformationJobObject(job, 1, &mut time as *mut _ as _, mem::size_of::<Accounting>() as u32, ptr::null_mut());
                log(file, format!("E {:.1} {:.1} {}", start.elapsed().as_secs_f64(), (time.user + time.kernel) as f64 / 1e7, status.code().unwrap_or(1)));
                exit(status.code().unwrap_or(1))
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}
fn wrap(args: &[String]) {
    let krate = args.iter().position(|a| a == "--crate-name").map(|i| args[i + 1].clone()).unwrap_or_default();
    let mut c = Command::new(&args[0]);
    c.args(&args[1..]);
    let Some(file) = env::var("MEM_LOG").ok().filter(|_| !krate.is_empty() && krate != "___") else { exit(c.status().unwrap().code().unwrap_or(1)) };
    let big = krate == "engine" || krate.starts_with("amberite");
    if big { c.args(["-Zunstable-options", "-Ztime-passes"]).env("RUSTC_BOOTSTRAP", "1").stderr(Stdio::piped()); }
    // As prewarm.toml has it.
    if krate == "engine" { c.arg("--jobs-frontend=4"); }
    if big { c.args(env::var("MEM_BIG").unwrap_or_default().split_whitespace()); }
    if krate == "engine" { c.args(env::var("MEM_ENGINE").unwrap_or_default().split_whitespace()); }
    let start = Instant::now();
    let mut child = c.spawn().unwrap();
    let pid = child.id();
    log(&file, format!("B {} {pid} {krate}{}", now(), if args.iter().any(|a| a == "--test") { "(test)" } else { "" }));
    if let Some(said) = child.stderr.take() {
        let (mut said, mut line) = (BufReader::new(said), vec![]);
        while said.read_until(b'\n', &mut line).unwrap() > 0 {
            match std::str::from_utf8(&line).ok().and_then(|l| l.strip_prefix("time:")) {
                Some(pass) => log(&file, format!("P {} {pid} {} {}", now(), pass.split(';').next().unwrap().trim(), pass.trim_end().rsplit('\t').next().unwrap())),
                None => std::io::stderr().write_all(&line).unwrap(),
            }
            line.clear();
        }
    }
    let status = child.wait().unwrap();
    log(&file, format!("X {} {pid} {:.1} {}", now(), start.elapsed().as_secs_f64(), memory(child.as_raw_handle()).peak_commit / MB));
    exit(status.code().unwrap_or(1))
}
