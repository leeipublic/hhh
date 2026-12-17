fn main() {
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            println!("cargo:rerun-if-changed=src/icon.m");
            cc::Build::new()
                .file("src/icon.m")
                .flag("-fobjc-arc")
                .compile("hhh_icons");
        }
        Ok("windows") => {
            println!("cargo:rerun-if-changed=src/icon.c");
            cc::Build::new().file("src/icon.c").compile("hhh_icons");
            println!("cargo:rustc-link-lib=shell32");
            println!("cargo:rustc-link-lib=ole32");
            println!("cargo:rustc-link-lib=gdi32");
        }
        _ => {}
    }
    // The trial is opt-in at compile time, never by webview, preference or
    // process environment at runtime. An OS update needs a new checked build.
    // Cargo cannot see an OS update (system files keep Apple's build date):
    // scripts pass the current build in HHH_MAC_OS_BUILD, which reruns this
    // script when it changes. Without it, rerun on every build and ask sysctl.
    if cfg!(target_os = "macos")
        && std::env::var_os("CARGO_FEATURE_MAC_SESSION_RECORDING").is_some()
    {
        println!("cargo:rerun-if-env-changed=HHH_MAC_OS_BUILD");
        let given = std::env::var("HHH_MAC_OS_BUILD")
            .ok()
            .filter(|v| !v.trim().is_empty());
        if given.is_none() {
            println!("cargo:rerun-if-changed=.hhh-mac-os-build-is-always-checked");
        }
        let build = given.or_else(|| {
            std::process::Command::new("/usr/sbin/sysctl")
                .args(["-n", "kern.osversion"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
        });
        match build.as_deref().map(str::trim) {
            Some(build)
                if !build.is_empty()
                    && build.len() <= 32
                    && build.bytes().all(|b| b.is_ascii_alphanumeric()) =>
            {
                println!("cargo:rustc-env=HHH_CHECKED_MAC_BUILD={build}");
            }
            _ => {
                // Never let an ambient shell value stand in for a checked build.
                println!("cargo:rustc-env=HHH_CHECKED_MAC_BUILD=");
                println!(
                    "cargo:warning=App recording stays off: the macOS build could not be read."
                );
            }
        }
    }
    let manifest = tauri_build::AppManifest::new().commands(&[
        "set_language",
        "window_control",
        "project_files",
        "index_report",
        "recording_item",
        "state",
        "history_storage",
        "pending_page",
        "inspect_record",
        "activity_support",
        "activity_grant",
        "activity_revoke",
        "activity_delete",
        "activity_reset",
        "scene_action",
        "import_history",
        "choose_folder",
        "split_project",
        "cancel_split",
        "retire_child",
        "reconnect_folder",
        "set_app_recording_preference",
        "stop_session_apps",
        "app_icon",
        "list_app_sessions",
        "preview_session_apps",
        "erase_app_session",
        "start_tracking",
        "pause_tracking",
        "work_action",
        "work_history",
        "set_autostart",
        "export_record",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to build the desktop command manifest");
}
