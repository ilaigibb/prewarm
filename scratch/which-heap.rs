unsafe extern "system" { fn GetProcessHeap() -> *const u32; }
fn main() { let sig = unsafe { *GetProcessHeap().add(4) }; println!("{:#x} {}", sig, if sig == 0xddeeddee { "segment heap" } else { "old heap" }) }
