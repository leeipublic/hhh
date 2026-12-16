#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    if let Some(exit) = hhh_core::reader::start() {
        return exit;
    }
    hhh_desktop::run();
    std::process::ExitCode::SUCCESS
}
