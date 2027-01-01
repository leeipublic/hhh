/// Commands of the window. Each one also needs a permission in
/// `capabilities`.
const COMMANDS: &[&str] = &[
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
    "comparison_regions",
    "comparison_policy",
    "recording_links",
    "scene_action",
    "import_history",
    "choose_folder",
    "split_project",
    "cancel_split",
    "retire_child",
    "reconnect_folder",
    "authorize_keychain",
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
    "report_prepare",
    "report_status",
    "report_preview",
    "report_issue",
    "report_cancel",
    "report_history",
    "report_forget",
    "report_verify",
    "media_support",
    "media_status",
    "recording_preferences",
    "recording_remember",
    "media_prepare",
    "media_discard",
    "window_images",
    "window_image_open",
    "window_image_delete",
    "media_pick",
    "media_start",
    "media_add",
    "media_stop",
    "media_stop_all",
    "timeline_page",
    "timeline_link",
    "media_seek",
    "media_play",
    "timelapse_build",
    "timelapse_cancel",
    "media_export",
    "media_delete",
];

/// Reads `src/online/build.txt`, one directive per line:
/// `command <name>` adds a window command, `macos-objc <file>` compiles an
/// Objective-C file under `src/online` on macOS, and `macos-framework <name>`
/// links a system framework there. `#` starts a comment.
fn extension() -> Vec<&'static str> {
    let manifest = "src/online/build.txt";
    println!("cargo:rerun-if-changed={manifest}");
    let text = std::fs::read_to_string(manifest)
        .unwrap_or_else(|e| panic!("the online feature needs {manifest}: {e}"));
    let macos = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    let mut commands = Vec::new();
    let mut objc = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (directive, value) = line
            .split_once(char::is_whitespace)
            .map(|(d, v)| (d, v.trim()))
            .unwrap_or_else(|| panic!("{manifest}: no value in {line:?}"));
        let simple = !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b))
            && !value.split('/').any(|part| part.is_empty() || part == "..");
        assert!(simple, "{manifest}: unexpected value in {line:?}");
        match directive {
            "command" => commands.push(&*String::from(value).leak()),
            "macos-objc" => objc.push(format!("src/online/{value}")),
            "macos-framework" if macos => {
                println!("cargo:rustc-link-lib=framework={value}");
            }
            "macos-framework" => {}
            _ => panic!("{manifest}: unknown directive in {line:?}"),
        }
    }
    if macos && !objc.is_empty() {
        for file in &objc {
            println!("cargo:rerun-if-changed={file}");
        }
        cc::Build::new()
            .files(&objc)
            .flag("-fblocks")
            .flag("-fobjc-arc")
            .compile("hhh_online");
    }
    commands
}

/// Whether the build turned on an `online` feature that this crate declares.
/// Cargo passes an inherited `CARGO_FEATURE_ONLINE` through to build
/// scripts, so the variable alone does not show that the feature exists.
fn online() -> bool {
    if std::env::var_os("CARGO_FEATURE_ONLINE").is_none() {
        return false;
    }
    let manifest = std::fs::read_to_string("Cargo.toml").expect("Cargo.toml");
    let mut section = "";
    manifest.lines().map(str::trim).any(|line| {
        if line.starts_with('[') {
            section = line;
            return false;
        }
        section == "[features]" && line.split('=').next().map(str::trim) == Some("online")
    })
}

// Build only the native resources, even in a Cargo-only checkout.
fn menu_catalog() {
    use std::{collections::BTreeMap, fs, path::Path};
    type Messages = BTreeMap<String, String>;
    let mut packs = BTreeMap::<String, Messages>::new();
    let shared = Path::new("../locales");
    let extra = Path::new("../src/online/locales");
    println!("cargo:rerun-if-changed={}", shared.display());
    let extension = online();
    if extension {
        println!("cargo:rerun-if-changed={}", extra.display());
    }
    for entry in fs::read_dir(shared).expect("locale directory") {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        assert!(path.is_file() && !path.is_symlink());
        let tag = path.file_stem().unwrap().to_str().unwrap();
        assert!(
            tag.split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
        );
        let mut messages = Messages::new();
        let mut files = vec![path.clone()];
        if extension {
            let another = extra.join(path.file_name().unwrap());
            if !another.exists() {
                continue;
            }
            files.push(another);
        }
        for file in files {
            assert!(!file.is_symlink());
            println!("cargo:rerun-if-changed={}", file.display());
            let data: serde_json::Value =
                serde_json::from_slice(&fs::read(&file).unwrap()).expect("locale JSON");
            assert_eq!(data["tag"], tag);
            for (key, value) in data["messages"].as_object().unwrap() {
                if key.starts_with("native.") {
                    let value = value.as_str().expect("native label");
                    assert!(!value.trim().is_empty() && !value.contains('\0'));
                    assert!(messages.insert(key.clone(), value.to_owned()).is_none());
                }
            }
        }
        for name in [
            "native.open",
            "native.quit",
            "native.stop",
            "native.files",
            "native.pickerTitle",
            "native.pickerHint",
            "native.pickerSelect",
            "native.pickerCancel",
        ] {
            assert!(messages.contains_key(name), "{tag}: missing {name}");
        }
        assert_eq!(messages["native.open"].matches("{app}").count(), 1);
        assert_eq!(
            messages["native.unidentifiedApp"].matches("{id}").count(),
            1
        );
        for field in ["{name}", "{identifier}"] {
            assert_eq!(messages["native.editionMismatch"].matches(field).count(), 1);
        }
        packs.insert(tag.to_owned(), messages);
    }
    assert!(packs.contains_key("ko") && packs.contains_key("en"));
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("menus.json"), serde_json::to_vec(&packs).unwrap()).unwrap();
}

fn main() {
    menu_catalog();
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            println!("cargo:rerun-if-changed=src/media/macos/image.m");
            cc::Build::new()
                .file("src/media/macos/image.m")
                .flag("-fobjc-arc")
                .flag("-fblocks")
                .compile("hhh_image");
            println!("cargo:rerun-if-changed=src/icon.m");
            cc::Build::new()
                .file("src/icon.m")
                .flag("-fobjc-arc")
                .compile("hhh_icons");
            // Window capture, a library of its own. Only the screen-recording
            // feature's Rust module refers to it and links its frameworks, so
            // other builds leave it out at link time.
            println!("cargo:rerun-if-changed=src/media/macos/capture.m");
            cc::Build::new()
                .file("src/media/macos/capture.m")
                .flag("-fobjc-arc")
                .flag("-fblocks")
                .flag("-mmacosx-version-min=14.0")
                .flag("-Werror=unguarded-availability-new")
                .compile("hhh_media");
            // Timelapse rendering, export and the player. Its symbols are only
            // linked, with their frameworks, by the screen-recording build.
            println!("cargo:rerun-if-changed=src/media/macos/render.m");
            println!("cargo:rerun-if-changed=src/media/macos/render.h");
            cc::Build::new()
                .file("src/media/macos/render.m")
                .flag("-fobjc-arc")
                .flag("-mmacosx-version-min=14.0")
                .flag("-Werror=unguarded-availability-new")
                .compile("hhh_render");
        }
        Ok("windows") => {
            if cfg!(feature = "screen-recording") {
                windows_media();
            }
            println!("cargo:rerun-if-changed=src/media/windows/image.cpp");
            println!("cargo:rerun-if-changed=src/media/windows/paint.h");
            cc::Build::new()
                .cpp(true)
                .std("c++17")
                .flag("/EHsc")
                .file("src/media/windows/image.cpp")
                .compile("hhh_image");
            println!("cargo:rustc-link-lib=windowscodecs");
            println!("cargo:rustc-link-lib=user32");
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
    // The `online` feature is declared only by an edition that ships
    // `src/online`. It sets `hhh_online`, the one cfg the sources may test.
    println!("cargo:rustc-check-cfg=cfg(hhh_online)");
    let mut commands = COMMANDS.to_vec();
    if online() {
        println!("cargo:rustc-cfg=hhh_online");
        commands.extend(extension());
    }
    let manifest = tauri_build::AppManifest::new().commands(commands.leak());
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    // Windows only supports layered child windows when the executable
    // declares Windows 8 or newer compatibility. Retain common controls v6.
    #[cfg(windows)]
    let attributes = attributes.windows_attributes(
        tauri_build::WindowsAttributes::new().app_manifest(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#,
        ),
    );
    tauri_build::try_build(attributes).expect("failed to build the desktop command manifest");
}

fn windows_media() {
    println!("cargo:rerun-if-changed=src/media/windows");
    println!("cargo:rerun-if-changed=src/media/macos/render.h");
    let mut native = cc::Build::new();
    native
        .cpp(true)
        .opt_level(2)
        .std("c++17")
        .flag("/EHsc")
        .flag("/utf-8")
        .flag("/bigobj");
    // Older developer shells list the WinRT headers but omit the C++ projection.
    for dir in std::env::split_paths(&std::env::var_os("INCLUDE").unwrap_or_default()) {
        if let Some(sdk) = dir.parent() {
            let projection = sdk.join("cppwinrt");
            if projection
                .join("winrt/Windows.Graphics.Capture.h")
                .is_file()
            {
                native.include(projection);
                break;
            }
        }
    }
    for module in ["capture", "codec", "mp4", "player"] {
        native.file(format!("src/media/windows/{module}.cpp"));
    }
    native.compile("hhh_media");
    for library in [
        "d3d11",
        "d3dcompiler",
        "dxgi",
        "windowsapp",
        "dwmapi",
        "user32",
        "psapi",
        "wtsapi32",
        "version",
        "mfreadwrite",
        "shlwapi",
        "mfplat",
        "mfuuid",
        "oleaut32",
        "wmcodecdspuuid",
        "uuid",
    ] {
        println!("cargo:rustc-link-lib={library}");
    }
}
