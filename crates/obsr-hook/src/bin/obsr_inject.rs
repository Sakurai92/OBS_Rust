//! obsr_inject <pid> <dll>: injects from a process of the target's bitness
//! (built 32-bit as obsr_inject32.exe, like OBS' inject-helper32.exe).

#[cfg(windows)]
fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 3 {
        eprintln!("usage: obsr_inject <pid> <dll>");
        std::process::exit(2);
    }
    let pid: u32 = a[1].parse().unwrap_or(0);
    match obsr_hook::inject::inject_library(pid, std::path::Path::new(&a[2])) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(windows))]
fn main() {}
