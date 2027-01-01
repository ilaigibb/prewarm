//! `meter <out.json> <command...>`: what a command and everything it starts use, looked at four times a second.
use std::{collections::HashMap, env, ffi::c_void, fs, mem, process::{exit, Command}, ptr, thread, time::{Duration, Instant}};
type Handle = *mut c_void;
#[repr(C)] #[derive(Default)] struct Accounting { user: i64, kernel: i64, period_user: i64, period_kernel: i64, faults: u32, total: u32, active: u32, terminated: u32 }
#[repr(C)] struct Pids { assigned: u32, listed: u32, ids: [usize; 1024] }
#[repr(C)] #[derive(Default)] struct Memory { size: u32, faults: u32, peak_ram: usize, ram: usize, a: usize, b: usize, c: usize, d: usize, commit: usize, peak_commit: usize }
#[repr(C)] #[derive(Default)] struct Pc { size: u32, load: u32, ram: u64, free_ram: u64, commit: u64, free_commit: u64, rest: [u64; 3] }
#[link(name = "kernel32")] unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> Handle;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn QueryInformationJobObject(job: Handle, class: i32, info: *mut c_void, len: u32, written: *mut u32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn K32GetProcessMemoryInfo(process: Handle, info: *mut Memory, len: u32) -> i32;
    fn GlobalMemoryStatusEx(status: *mut Pc) -> i32;
    fn GetProcessTimes(process: Handle, created: *mut i64, ended: *mut i64, kernel: *mut i64, user: *mut i64) -> i32;
}
#[link(name = "ntdll")] unsafe extern "system" { fn NtQueryInformationProcess(process: Handle, class: i32, info: *mut c_void, len: u32, written: *mut u32) -> i32; }
struct Part { name: String, first: f64, last: f64, peak: usize, cpu: i64 }
fn name_of(process: Handle) -> String {
    let mut buffer = vec![0u64; 8192];
    if unsafe { NtQueryInformationProcess(process, 60, buffer.as_mut_ptr() as _, (buffer.len() * 8) as u32, ptr::null_mut()) } != 0 { return "?".into() }
    let units = (buffer[0] & 0xffff) as usize / 2;
    let line = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(buffer[1] as *const u16, units) });
    let program = match line.strip_prefix('"') { Some(rest) => rest.split('"').next(), None => line.split(' ').next() }.unwrap_or("");
    let program = program.rsplit(['\\', '/']).next().unwrap_or("").trim_end_matches(".exe").to_owned();
    let Some(name) = line.split("--crate-name ").nth(1).and_then(|rest| rest.split(' ').next()).filter(|_| program == "rustc") else { return program };
    let emit = line.split("--emit=").nth(1).and_then(|rest| rest.split(' ').next()).unwrap_or("link");
    format!("{name}{}{}", if line.contains(" --test") { " test" } else { "" }, if emit.contains("link") { "" } else { " check" })
}
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let (start, me) = (Instant::now(), std::process::id());
    let mb = |bytes: usize| bytes >> 20;
    unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        assert!(!job.is_null() && AssignProcessToJobObject(job, GetCurrentProcess()) != 0, "no job");
        let mut child = Command::new(&args[1]).args(&args[2..]).spawn().unwrap();
        let mut parts: HashMap<(u32, i64), Part> = HashMap::new();
        let (mut peak_ram, mut peak_commit, mut at_peak, mut least_ram, mut least_commit, mut near) = (0, 0, String::new(), u64::MAX, u64::MAX, Vec::new());
        loop {
            let done = child.try_wait().unwrap();
            let now = start.elapsed().as_secs_f64();
            let mut pids: Pids = mem::zeroed();
            QueryInformationJobObject(job, 3, &mut pids as *mut _ as _, mem::size_of::<Pids>() as u32, ptr::null_mut());
            let (mut ram, mut commit, mut running) = (0, 0, Vec::new());
            for &pid in &pids.ids[..(pids.listed as usize).min(1024)] {
                if pid as u32 == me { continue }
                let process = OpenProcess(0x1000, 0, pid as u32);
                if process.is_null() { continue }
                let mut used = Memory::default();
                if K32GetProcessMemoryInfo(process, &mut used, mem::size_of::<Memory>() as u32) != 0 {
                    ram += used.ram; commit += used.commit;
                    let (mut created, mut ended, mut kernel, mut user) = (0, 0, 0, 0);
                    GetProcessTimes(process, &mut created, &mut ended, &mut kernel, &mut user);
                    let part = parts.entry((pid as u32, created)).or_insert_with(|| Part { name: name_of(process), first: now, last: now, peak: 0, cpu: 0 });
                    (part.last, part.peak, part.cpu) = (now, used.peak_commit, kernel + user);
                    running.push((used.commit, part.name.clone()));
                }
                CloseHandle(process);
            }
            let mut pc = Pc { size: mem::size_of::<Pc>() as u32, ..Default::default() };
            GlobalMemoryStatusEx(&mut pc);
            (peak_ram, least_ram, least_commit) = (ram.max(peak_ram), pc.free_ram.min(least_ram), pc.free_commit.min(least_commit));
            near.push(commit);
            if commit > peak_commit {
                peak_commit = commit;
                running.sort_by(|a, b| b.cmp(a));
                at_peak = running.iter().filter(|r| mb(r.0) > 200).map(|(c, n)| format!("{n} {}", mb(*c))).collect::<Vec<_>>().join(", ");
            }
            if let Some(status) = done {
                let mut time = Accounting::default();
                QueryInformationJobObject(job, 1, &mut time as *mut _ as _, mem::size_of::<Accounting>() as u32, ptr::null_mut());
                let code = status.code().unwrap_or(1);
                let high = near.iter().filter(|&&c| c > 8 << 30).count() as f64 / near.len() as f64 * now;
                let mut big: Vec<_> = parts.values().filter(|p| mb(p.peak) > 500).collect();
                big.sort_by(|a, b| a.first.total_cmp(&b.first));
                let big: Vec<_> = big.iter().map(|p| format!("{{\"name\":\"{}\",\"from\":{:.0},\"to\":{:.0},\"mb\":{},\"cpu\":{:.0}}}", p.name, p.first, p.last, mb(p.peak), p.cpu as f64 / 1e7)).collect();
                fs::write(&args[0], format!("{{\"code\":{code},\"s\":{now:.1},\"cpu\":{:.1},\"ram\":{},\"commit\":{},\"freeRam\":{},\"freeCommit\":{},\"over8\":{high:.0},\"atPeak\":\"{at_peak}\",\"parts\":[{}]}}", (time.user + time.kernel) as f64 / 1e7, mb(peak_ram), mb(peak_commit), least_ram >> 20, least_commit >> 20, big.join(","))).unwrap();
                exit(code)
            }
            thread::sleep(Duration::from_millis(250));
        }
    }
}
