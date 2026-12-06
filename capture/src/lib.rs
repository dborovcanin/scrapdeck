mod paths;
pub use paths::file_paths;

#[cfg(target_os = "linux")]
mod client;
#[cfg(target_os = "linux")]
pub use client::*;
