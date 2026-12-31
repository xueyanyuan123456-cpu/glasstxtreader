#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod favorites;
mod glass;
mod loader;
mod search;
mod settings;
mod textlogic;
mod theme;

#[cfg(windows)]
mod app;

fn main() {
    #[cfg(windows)]
    {
        std::process::exit(app::run());
    }
    #[cfg(not(windows))]
    {
        eprintln!("glasstxtreader is a Windows app; build with --target x86_64-pc-windows-msvc");
    }
}
