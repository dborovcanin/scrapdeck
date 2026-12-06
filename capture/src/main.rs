#[cfg(target_os = "linux")]
mod backend;
#[cfg(target_os = "linux")]
mod cli;
#[cfg(target_os = "linux")]
mod history;
#[cfg(target_os = "linux")]
mod picture;
#[cfg(target_os = "linux")]
mod service;

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = cli::run() {
        eprintln!("Scrapdeck capture: {error:#}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Scrapdeck capture currently supports Linux on Wayland or X11.");
    std::process::exit(1);
}
