#![forbid(unsafe_code)]

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("rigyard-launch: Linux only");
    std::process::exit(70);
}

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(70);
}
