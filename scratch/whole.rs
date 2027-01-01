//! `whole <file> <command...>`: runs a command and everything it starts in a Windows job, and adds one JSON line to the
//! file: seconds, processor seconds, peak of all reserved memory (the job's own count) and of all RAM (looked at 20 times a second).
use std::{env, ffi::c_void, fs, io::Write, mem::size_of, os::windows::{io::AsRawHandle, process::CommandExt}, process::*, ptr, thread, time::*};
#[repr(C)] #[derive(Default)] struct Mem { cb: u32, faults: u32, peak_ws: usize, ws: usize, a: usize, b: usize, c: usize, d: usize, page: usize, peak_page: usize }
#[repr(C)] #[derive(Default)] struct Times { user: i64, kernel: i64, _u: i64, _k: i64, faults: u32, total: u32, active: u32, ended: u32 }
#[repr(C)] #[derive(Default)] struct Limits { basic: [u64; 8], io: [u64; 6], process: usize, job: usize, peak_process: usize, peak_job: usize }
#[repr(C)] struct List { assigned: u32, inside: u32, ids: [usize; 512] }
#[link(name = "kernel32")] unsafe extern "system" {
    fn K32GetProcessMemoryInfo(h: *mut c_void, m: *mut Mem, n: u32) -> i32;
    fn CreateJobObjectW(a: *const c_void, n: *const u16) -> *mut c_void;
    fn AssignProcessToJobObject(j: *mut c_void, p: *mut c_void) -> i32;
    fn QueryInformationJobObject(j: *mut c_void, class: i32, info: *mut c_void, n: u32, r: *mut u32) -> i32;
    fn OpenProcess(a: u32, i: i32, id: u32) -> *mut c_void;
    fn CloseHandle(h: *mut c_void) -> i32;
}
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        // This program joins the job itself, so nothing its child starts can be missed. It uses about 1 MB.
        assert!(AssignProcessToJobObject(job, -1isize as _) != 0);
        let t = Instant::now();
        let mut child = Command::new(&args[1]).args(&args[2..]).creation_flags(0).spawn().unwrap();
        let _ = child.as_raw_handle();
        let (mut ram, mut biggest) = (0, 0);
        let status = loop {
            if let Some(s) = child.try_wait().unwrap() { break s }
            let mut list: List = std::mem::zeroed();
            QueryInformationJobObject(job, 3, &mut list as *mut _ as _, size_of::<List>() as u32, ptr::null_mut());
            let mut sum = 0;
            for &id in &list.ids[..(list.inside as usize).min(512)] {
                let h = OpenProcess(0x1000, 0, id as u32); if h.is_null() { continue }
                let mut m = Mem { cb: size_of::<Mem>() as u32, ..Default::default() };
                K32GetProcessMemoryInfo(h, &mut m, m.cb); CloseHandle(h); sum += m.ws; biggest = biggest.max(m.ws);
            }
            ram = ram.max(sum); thread::sleep(Duration::from_millis(50));
        };
        let s = t.elapsed().as_secs_f64();
        let (mut times, mut limits) = (Times::default(), Limits::default());
        assert!(QueryInformationJobObject(job, 1, &mut times as *mut _ as _, size_of::<Times>() as u32, ptr::null_mut()) != 0);
        assert!(QueryInformationJobObject(job, 9, &mut limits as *mut _ as _, size_of::<Limits>() as u32, ptr::null_mut()) != 0);
        let line = format!("{{\"total\":{s:.2},\"cpu\":{:.1},\"kernel\":{:.1},\"ram\":{:.3},\"commit\":{:.3},\"biggest\":{:.3},\"ok\":{}}}\n", (times.user + times.kernel) as f64 / 1e7, times.kernel as f64 / 1e7, ram as f64 / 1e9, limits.peak_job as f64 / 1e9, biggest as f64 / 1e9, status.success());
        fs::OpenOptions::new().create(true).append(true).open(&args[0]).unwrap().write_all(line.as_bytes()).unwrap();
        exit(status.code().unwrap_or(1));
    }
}
