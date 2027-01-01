//! The official rustc driver with jemalloc's heap profiler. A thread logs live and resident memory every 50 ms and
//! writes a heap profile each time live memory passes its old high by 2%, so the last profile is the peak.
//! HEAP_DIR: where the log and the profiles go. Without it this is a plain rustc.
#![feature(rustc_private)]
extern crate rustc_driver;
use std::{ffi::{CString, c_char, c_int, c_void}, io::Write, process::ExitCode, ptr, time::{Duration, SystemTime}};
use tikv_jemalloc_sys as je;

#[used] static A: unsafe extern "C" fn(usize, usize) -> *mut c_void = je::calloc;
#[used] static B: unsafe extern "C" fn(*mut *mut c_void, usize, usize) -> c_int = je::posix_memalign;
#[used] static C: unsafe extern "C" fn(usize, usize) -> *mut c_void = je::aligned_alloc;
#[used] static D: unsafe extern "C" fn(usize) -> *mut c_void = je::malloc;
#[used] static E: unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void = je::realloc;
#[used] static F: unsafe extern "C" fn(*mut c_void) = je::free;

fn now() -> u128 { SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis() }
fn stat(name: &str) -> usize {
    let (name, mut v, mut len) = (CString::new(name).unwrap(), 0usize, 8usize);
    unsafe { je::mallctl(name.as_ptr(), &raw mut v as _, &raw mut len, ptr::null_mut(), 0) };
    v
}
fn dump(file: &str) -> c_int {
    let (name, file) = (CString::new("prof.dump").unwrap(), CString::new(file).unwrap());
    let mut at: *const c_char = file.as_ptr();
    unsafe { je::mallctl(name.as_ptr(), ptr::null_mut(), ptr::null_mut(), &raw mut at as _, 8) }
}
fn main() -> ExitCode {
    if let Ok(dir) = std::env::var("HEAP_DIR") {
        std::thread::spawn(move || {
            let (mut log, mut high, mut n) = (std::fs::File::create(format!("{dir}/live.txt")).unwrap(), 50usize << 20, 0);
            loop {
                let mut epoch = 1u64;
                unsafe { je::mallctl(c"epoch".as_ptr(), ptr::null_mut(), ptr::null_mut(), &raw mut epoch as _, 8) };
                let live = stat("stats.allocated");
                writeln!(log, "{} {} {} {} {}", now(), live >> 20, stat("stats.active") >> 20, stat("stats.resident") >> 20, stat("stats.metadata") >> 20).unwrap();
                if live > high + high / 50 {
                    high = live; n += 1;
                    let r = dump(&format!("{dir}/{n:03}.heap"));
                    writeln!(log, "D {} {n:03} {} {r}", now(), live >> 20).unwrap();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
    rustc_driver::main()
}
