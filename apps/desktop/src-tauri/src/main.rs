#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    // Before any thread or store access. The CLI and the desktop app of one
    // edition share records and credentials.
    if let Err(message) = hhh_core::edition::install(hhh_desktop::edition()) {
        eprintln!("hhh: {message}");
        return std::process::ExitCode::from(2);
    }
    if let Some(exit) = hhh_core::reader::start() {
        return exit;
    }
    if let Some(exit) = hhh_desktop::command_line() {
        return exit;
    }
    hhh_desktop::run();
    std::process::ExitCode::SUCCESS
}
