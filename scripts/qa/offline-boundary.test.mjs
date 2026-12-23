import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, posix } from "node:path";
const root = process.env.HHH_SOURCE_ROOT || process.cwd();
const desktop = join(root, "apps/desktop");
const native = join(desktop, "src-tauri");
const read = (path) => readFileSync(path, "utf8");
test("desktop ships only the local host and no online build switch", () => {
  for (const file of [
    "session.rs",
    "outbox.rs",
    "outbox",
    "manage.rs",
    "materials.rs",
    "drafts.rs",
  ]) {
    assert.equal(existsSync(join(native, "src", file)), false, file);
  }
  assert.doesNotMatch(
    read(join(native, "Cargo.toml")),
    /^(?:reqwest|local-integration|offline-only|online)\s*=/m,
  );
});
const online =
  /\b(?:reqwest|publish_action|publish_session_apps|share_work|TcpListener|TcpStream|XMLHttpRequest|WebSocket|EventSource|tauri_plugin_updater|tauri_plugin_http|updater_builder)\b|\bfetch\s*\(|plugin:(?:updater|http)\||\/v1\/(?:auth|sessions|app-catalog|desktop-updates)|https:\/\/hhh\.zone(?:\/|["'])/;
const sources = (dir, pattern) =>
  readdirSync(dir, { recursive: true })
    .filter((f) => pattern.test(f))
    .map((name) => [join(dir, name), read(join(dir, name))]);
test("no in-app updater, its plugin or its endpoints", () => {
  // The updater and HTTP plugins make their own requests, so neither may be
  // built in, configured or called, by Rust or by the window.
  const plugins = /tauri-plugin-(?:updater|http)\b/;
  assert.doesNotMatch(read(join(native, "Cargo.toml")), plugins);
  assert.doesNotMatch(
    read(join(root, "Cargo.lock")),
    /^name = "tauri-plugin-(?:updater|http)"$/m,
  );
  const config = JSON.parse(read(join(native, "tauri.conf.json")));
  assert.equal(config.plugins?.updater, undefined);
  assert.equal(config.bundle?.createUpdaterArtifacts, undefined);
  for (const manifest of [
    join(root, "package.json"),
    join(desktop, "package.json"),
  ]) {
    assert.doesNotMatch(
      read(manifest),
      /@tauri-apps\/plugin-(?:updater|http)\b/,
    );
  }
  for (const source of [
    'tauri-plugin-updater = "2"',
    "tauri_plugin_updater::Builder::new().build()",
    "app.updater_builder().endpoints(urls)",
    "tauri_plugin_http::init()",
    'invoke("plugin:updater|check")',
    ...["darwin/aarch64", "windows/x86_64"].map(
      (target) =>
        new URL(
          `v1/desktop-updates/stable/${target}/0.1.0`,
          "https://example.test/",
        ).href,
    ),
  ]) {
    assert.ok(
      plugins.test(source) || online.test(source),
      `the guard sees ${source}`,
    );
  }
});
test("no account, remote delivery or network catalog in app sources", () => {
  for (const dir of [join(native, "src"), join(desktop, "src")]) {
    for (const [name, source] of sources(dir, /\.(rs|tsx?|mjs)$/)) {
      assert.equal(online.exec(source)?.[0], undefined, name);
    }
  }
});
test("tests and fixtures call no online command, service or approval ID", () => {
  // A regular expression handed to a negative assertion is a guard, not a
  // use, so it is removed before the scan.
  const guard =
    /(\.not\.toMatch\(|\bdoesNotMatch\([^,()]*,)\s*\/(?:\\.|[^/\\\n])+\/[a-z]*/g;
  let files = 0;
  for (const dir of [join(root, "e2e"), join(root, "tests")]) {
    for (const [name, source] of sources(dir, /\.(tsx?|m?js)$/)) {
      files++;
      const match = new RegExp(`${online.source}|\\bpreviewId\\b`).exec(
        source.replace(guard, "$1"),
      );
      assert.equal(match?.[0], undefined, name);
    }
  }
  assert.ok(files > 0);
});
test("different installation and data roots, no remote webview connections", () => {
  const config = JSON.parse(read(join(native, "tauri.conf.json")));
  assert.equal(config.identifier, "zone.hhh.offline");
  assert.equal(config.productName, "hhh Offline");
  assert.match(
    config.app.security.csp,
    /connect-src 'self' ipc: http:\/\/ipc.localhost;/,
  );
  const src = read(join(native, "src/lib.rs"));
  // The records folder comes from the installed edition, never a literal,
  // under the same local data folder as before.
  assert.match(
    src,
    /hhh_core::watch::records_folder\(\s*&app\.path\(\)\.local_data_dir\(\)\?,\s*hhh_core::edition::current\(\)\?,?\s*\)/,
  );
  assert.doesNotMatch(src, /join\("hhh(?:-offline)?"\)/);
});
test("local session views have no destination or approval ID", () => {
  const src = read(join(native, "src/app_sessions/projection.rs"));
  assert.doesNotMatch(src, /target: &str|previewId/);
});
test("credential service and executable are separate from standard installations", () => {
  const edition = read(join(root, "crates/edition/src/lib.rs"));
  for (const [name, value] of [
    ["APP_NAME", "hhh Offline"],
    ["BUNDLE_ID", "zone.hhh.offline"],
    ["KEYCHAIN_SERVICE", "hhh.offline.project.v1"],
    ["RECORDS_FOLDER", "hhh-offline"],
  ]) {
    assert.ok(edition.includes(`pub const ${name}: &str = "${value}";`), name);
  }
  assert.match(
    edition,
    /\bEdition \{\s*keychain_service: \$crate::KEYCHAIN_SERVICE,\s*records_folder: \$crate::RECORDS_FOLDER,\s*\}/,
  );
  assert.doesNotMatch(
    read(join(root, "crates/edition/Cargo.toml")),
    /^\[(?:target\..*\.)?dependencies\]/m,
  );
  // Both binaries install this edition first, from the one macro: the
  // desktop app through `edition()` in its library, the one place another
  // edition may change it. Only the desktop test helper installs another,
  // the test edition.
  for (const [file, edition] of [
    [join(root, "crates/cli/src/main.rs"), "hhh_edition::edition!\\(\\)"],
    [join(native, "src/main.rs"), "hhh_desktop::edition\\(\\)"],
  ]) {
    assert.match(
      read(file),
      new RegExp(
        `fn main\\(\\) -> (?:std::process::)?ExitCode \\{\\s*(?:\\/\\/[^\\n]*\\s*)*if let Err\\(message\\) = hhh_core::edition::install\\(${edition}\\)`,
      ),
      file,
    );
  }
  assert.match(
    read(join(native, "src/lib.rs")),
    /#\[cfg\(not\(hhh_online\)\)\]\npub fn edition\(\) -> hhh_core::edition::Edition \{\n {4}hhh_edition::edition!\(\)\n\}\n/,
  );
  const installs = [];
  for (const dir of [join(root, "crates/cli/src"), join(native, "src")]) {
    for (const name of readdirSync(dir, { recursive: true }).filter((f) =>
      f.endsWith(".rs"),
    )) {
      const source = read(join(dir, name));
      // No struct literal; a function may return an `Edition`.
      assert.doesNotMatch(source, /(?<!->[\s\w:]*)\bEdition\s*\{/, name);
      const calls = source.split("edition::install").length - 1;
      const args = [
        ...source.matchAll(/edition::install\(([^()]*(?:\(\))?)\)/g),
      ].map(([, arg]) => `${name}: ${arg}`);
      assert.equal(args.length, calls, name);
      installs.push(...args);
    }
  }
  assert.deepEqual(installs.sort(), [
    "lib.rs: hhh_core::edition::TEST",
    "main.rs: hhh_desktop::edition()",
    "main.rs: hhh_edition::edition!()",
  ]);
  // The engine takes both identifiers from the installed edition only. The
  // test edition is the one value it may name.
  const core = join(root, "crates/core/src");
  for (const name of readdirSync(core, { recursive: true }).filter((f) =>
    f.endsWith(".rs"),
  )) {
    let source = read(join(core, name));
    if (name === "edition.rs") {
      source = source
        .replace('keychain_service: "hhh.test.project.v1"', "")
        .replace('records_folder: "hhh-test"', "");
    }
    assert.doesNotMatch(
      source,
      /\.project\.v1|hhh[.-](?:offline|test)|join\("hhh|Application Support\/hhh/,
      name,
    );
  }
  assert.match(read(join(native, "Cargo.toml")), /name = "hhh-offline"/);
});
test("the desktop host always uses bundled assets without a dev server", () => {
  const build = JSON.parse(read(join(native, "tauri.conf.json"))).build;
  assert.equal(build.devUrl, undefined);
  assert.equal(build.beforeDevCommand, undefined);
  assert.equal(build.frontendDist, "../dist");
  assert.match(
    read(join(native, "Cargo.toml")),
    /^default\s*=\s*\["custom-protocol"\]/m,
  );
});
test("shared app code names the edition only through its identifier files", () => {
  const edition = read(join(desktop, "src/edition.ts"));
  for (const line of [
    'export const APP_NAME = "hhh Offline";',
    'export const LANGUAGE_KEY = "hhh-offline.language";',
    'export const EDITION_LABEL = { ko: "오프라인", en: "Offline" } as const;',
  ]) {
    assert.ok(edition.includes(line), line);
  }
  assert.match(
    read(join(root, "crates/edition/src/lib.rs")),
    /pub fn accepts_identifier\(id: &str\) -> bool \{\s*id == BUNDLE_ID\s*\}/,
  );
  const literal =
    /hhh Offline|hhh[.-]offline|zone\.hhh|오프라인|\bOffline\b|"hhh"/;
  for (const file of [
    join(desktop, "src/i18n.ts"),
    join(desktop, "src/Language.tsx"),
    join(desktop, "src/Preferences.tsx"),
    join(native, "src/shell.rs"),
    join(native, "src/lib.rs"),
  ]) {
    assert.doesNotMatch(read(file), literal, file);
  }
  assert.match(
    read(join(desktop, "src/i18n.ts")),
    /import \{ LANGUAGE_KEY \} from "\.\/edition\.js";/,
  );
  // The desktop app refuses a build whose bundled identity is another
  // edition's, before any plugin or store opens, from the one embedded config.
  const lib = read(join(native, "src/lib.rs"));
  assert.match(
    lib,
    /pub fn run\(\) \{\s*let context = tauri::generate_context!\(\);\s*if let Some\(message\) = edition_mismatch\(&context\.config\(\)\.identifier\) \{\s*refuse_to_start\(message\);\s*\}\s*let builder = tauri::Builder::default\(\);/,
  );
  assert.equal(lib.split("generate_context!").length - 1, 1);
  assert.match(lib, /\.build\(context\)/);
  assert.match(
    lib,
    /fn edition_mismatch\(identifier: &str\) -> Option<String> \{\s*if hhh_edition::accepts_identifier\(identifier\) \{\s*return None;\s*\}/,
  );
  // A GUI build has no console: the reason shows in a native dialog first.
  const refuse = lib.slice(lib.indexOf("fn refuse_to_start("));
  assert.match(
    refuse.slice(0, refuse.indexOf("\n}\n") + 2),
    /^fn refuse_to_start\(message: String\) -> ! \{[\s\S]*rfd::MessageDialog::new\(\)[\s\S]*\.set_description\(message\)[\s\S]*\.show\(\);\s*std::process::exit\(EDITION_MISMATCH\);\s*\}$/,
  );
  assert.match(lib, /const EDITION_MISMATCH: i32 = 78;/);
  // The tray starts in Korean, like the window, and names the app.
  assert.match(lib, /shell::tray_text\("ko"\)/);
  assert.match(lib, /\.tooltip\(hhh_edition::APP_NAME\)/);
});
test("online extension points are absent here and pinned in shared sources", () => {
  // Another edition adds its own code in these places. None of them exists
  // here, and no `online` module may appear anywhere else in the sources.
  for (const path of [
    join(native, "src/online"),
    join(native, "src/online.rs"),
    join(desktop, "src/online"),
  ]) {
    assert.equal(existsSync(path), false, path);
  }
  for (const dir of [join(native, "src"), join(desktop, "src")]) {
    for (const name of readdirSync(dir, { recursive: true })) {
      assert.doesNotMatch(name, /(?:^|[\\/])online(?:\.\w+)?$/, name);
    }
  }
  // The shared config is the only one: the Tauri CLI would merge another.
  assert.deepEqual(
    readdirSync(native).filter((f) =>
      /\.conf\.json5?$|^tauri(?:\.\w+)?\.toml$/i.test(f),
    ),
    ["tauri.conf.json"],
  );
  // The build script declares and sets one cfg, and only for one feature
  // besides the recording trial.
  const build = read(join(native, "build.rs"));
  assert.deepEqual(
    [...build.matchAll(/rustc-(check-cfg|cfg)=([^"\s]*)/g)].map(
      ([, kind, value]) => `${kind} ${value}`,
    ),
    ["check-cfg cfg(hhh_online)", "cfg hhh_online"],
  );
  assert.deepEqual(
    [...build.matchAll(/CARGO_FEATURE_(\w+)/g)].map(([, name]) => name).sort(),
    ["MAC_SESSION_RECORDING", "ONLINE", "ONLINE"],
  );
  // Directives and variable names are written out, so the lists above see
  // every one: no directive is formatted and no variable name is built.
  const directives = new Set([
    "rerun-if-changed",
    "rerun-if-env-changed",
    "rustc-cfg",
    "rustc-check-cfg",
    "rustc-env",
    "rustc-link-lib",
    "warning",
  ]);
  for (const [, directive] of build.matchAll(/\bcargo::?([^="\s]*)/g)) {
    assert.ok(directives.has(directive), `build.rs: cargo:${directive}`);
  }
  assert.doesNotMatch(build, /\benv::vars|\bvar(?:_os)?\(\s*[^"\s]/);
  // No other cfg is declared to the compiler, which rejects unknown ones.
  for (const manifest of [
    join(root, "Cargo.toml"),
    join(native, "Cargo.toml"),
    ...readdirSync(join(root, "crates")).map((name) =>
      join(root, "crates", name, "Cargo.toml"),
    ),
  ]) {
    assert.doesNotMatch(read(manifest), /check-cfg|unexpected_cfgs/, manifest);
  }
  for (const dir of [root, desktop, native]) {
    for (const name of ["config", "config.toml"]) {
      assert.equal(existsSync(join(dir, ".cargo", name)), false, dir);
    }
  }
  for (const [name, source] of sources(join(root, ".github"), /\.ya?ml$/)) {
    assert.doesNotMatch(source, /--cfg\b/, name);
  }
  // Rust sources test only the features their own crate declares, so no
  // feature of another edition can be named in shared code.
  const declared = (manifest) => {
    const section = read(manifest).split(/^\[features\]$/m)[1] ?? "";
    return [...section.split(/^\[/m)[0].matchAll(/^([\w-]+)\s*=/gm)].map(
      ([, name]) => name,
    );
  };
  const crates = [
    [native, join(native, "src")],
    ...readdirSync(join(root, "crates")).map((name) => [
      join(root, "crates", name),
      join(root, "crates", name),
    ]),
  ];
  for (const [crate, dir] of crates) {
    const features = declared(join(crate, "Cargo.toml"));
    // Only an edition with `src/online` declares the feature that sets
    // `hhh_online`.
    assert.ok(!features.includes("online"), crate);
    const files = sources(dir, /\.rs$/);
    if (crate === native) files.push([join(native, "build.rs"), build]);
    for (const [name, source] of files) {
      for (const [, feature] of source.matchAll(/\bfeature\s*=\s*"([^"]*)"/g)) {
        assert.ok(features.includes(feature), `${name}: ${feature}`);
      }
      if (crate !== native) assert.doesNotMatch(source, /hhh_online/, name);
    }
  }
  // Every `hhh_online` site is one of these lines. Each declares a module
  // from `src/online` or hands one call over to it, so code of another
  // edition cannot grow inside a shared file. `cfg(not(hhh_online))` items
  // are the defaults this edition compiles. Tests, examples and benches are
  // scanned too; the build script was checked above.
  const sites = [];
  let defaults = 0;
  const rust = readdirSync(native, { recursive: true })
    .map((name) => name.replaceAll("\\", "/"))
    .filter(
      (name) =>
        name.endsWith(".rs") &&
        name !== "build.rs" &&
        !/^(?:gen|target)\//.test(name),
    );
  assert.ok(rust.includes("src/lib.rs"));
  for (const name of rust) {
    const lines = read(join(native, name)).split("\n");
    lines.forEach((line, i) => {
      const text = line.trim();
      if (!text.includes("hhh_online") || text.startsWith("//")) return;
      if (text === "#[cfg(not(hhh_online))]") {
        assert.doesNotMatch(lines[i + 1], /\bonline(?:_ext)?::/, name);
        defaults++;
        return;
      }
      const module =
        /^#\[cfg\(hhh_online\)\] #\[rustfmt::skip\] (?:#\[path = "([^"]+)"\] )?mod (online|online_ext);$/.exec(
          text,
        );
      if (module) {
        const [, path, ident] = module;
        // Without `#[path]`, only the crate root may declare `online`.
        const resolved = path
          ? posix.normalize(posix.join(posix.dirname(name), path))
          : name === "src/lib.rs" && ident === "online" && "src/online.rs";
        assert.match(resolved || "", /^src\/online(?:\.rs|\/\w+\.rs)$/, name);
        sites.push(`${name}: mod ${ident} = ${resolved}`);
        return;
      }
      assert.equal(text, "#[cfg(hhh_online)]", `${name}:${i + 1}`);
      const call = lines[i + 1].trim();
      assert.match(
        call,
        /^(?:return |let \w+ = |(?:pub )?use |\w+: )?(?:online|online_ext)::\w+(?:\((?:&?\w+(?:\(\))?(?:, )?)*\)\??)?[;,]$/,
        `${name}:${i + 2}`,
      );
      sites.push(`${name}: ${call}`);
    });
  }
  assert.deepEqual(sites.sort(), [
    "src/app_sessions/catalog.rs: mod online_ext = src/online/catalog.rs",
    "src/app_sessions/catalog.rs: pub use online_ext::current;",
    "src/app_sessions/projection.rs: mod online_ext = src/online/session_apps.rs",
    "src/app_sessions/store.rs: mod online_ext = src/online/catalog_store.rs",
    "src/journal.rs: mod online_ext = src/online/journal.rs",
    "src/lib.rs: extension: online::state(&app),",
    "src/lib.rs: mod online = src/online.rs",
    "src/lib.rs: online::quit(app);",
    "src/lib.rs: online::setup(app, &directory)?;",
    "src/lib.rs: pub use online::command_line;",
    "src/lib.rs: pub use online::edition;",
    "src/lib.rs: return online::around_erase(&app, &project, &session_id, erase_session);",
    "src/lib.rs: return online::handler(local_commands());",
    "src/lib.rs: use online::service_key;",
    "src/report/mod.rs: mod online_ext = src/online/report_qr.rs",
    "src/report/mod.rs: pub use online_ext::qr;",
    "src/runtime.rs: mod online_ext = src/online/runtime.rs",
  ]);
  assert.equal(defaults, 9);
  const lib = read(join(native, "src/lib.rs"));
  assert.match(lib, /#\[cfg\(not\(hhh_online\)\)\]\s*#\[cfg\(windows\)\]\s*let builder = builder\.plugin\([\s\S]*?\.on_navigation\(\|_, url\| windows::webview_policy::local_page\(url\)\)/);
  const main = read(join(native, "src/main.rs"));
  assert.match(main, /if let Some\(exit\) = hhh_desktop::command_line\(\) \{\s*return exit;\s*\}\s*hhh_desktop::run\(\)/);
});
test("interface slots stay empty here and their loader stays out of this build", () => {
  // Another edition's parts load only in a `--mode online` build. The loader
  // names one module, gated by the mode, and no part by its purpose.
  const slots = read(join(desktop, "src/slots.tsx"));
  assert.equal(slots.split("import.meta.glob").length - 1, 1);
  assert.match(
    slots,
    /import\.meta\.env\.MODE === "online"\s*\?\s*import\.meta\.glob<[^>]*>\("\.\/online\/index\.tsx"\)\s*:\s*\{\}/,
  );
  assert.equal(online.exec(slots)?.[0], undefined);
  assert.doesNotMatch(slots, /https?:/);
  // The places are named after where they sit, and only these exist. A new
  // place or reworded sentence is added here on purpose.
  const block = (start) => slots.slice(slots.indexOf(start)).split("\n};")[0];
  assert.deepEqual(
    [...block("export type Slots = {").matchAll(/^ {2}(\w+)\?:/gm)].map(
      ([, name]) => name,
    ),
    [
      "Root",
      "AppTop",
      "AppBody",
      "RailTop",
      "RailEnd",
      "TimelapseAction",
      "ProjectNav",
      "ReportRecovery",
      "ReportActions",
      "workView",
      "albumViews",
      "preferencePages",
      "useJournal",
      "useWorkLog",
      "useCopy",
      "sceneErrors",
      "beforeStart",
      "projectBadge",
    ],
  );
  assert.deepEqual(
    [
      ...slots
        .slice(slots.indexOf("export type CopyKey ="))
        .split(";")[0]
        .matchAll(/"([\w.]+)"/g),
    ].map(([, key]) => key),
    [
      "header.storage",
      "archive.summary",
      "import.dates",
      "import.original",
      "inspection.excluded",
      "recording.apps",
      "preferences.privacy",
      "sessionApps.delete",
      "sessionApps.deleteFailed",
      "journal.tools",
      "album.fallback",
      "album.delete",
    ],
  );
  // Only the loader reads the mode, so shared code cannot grow a second
  // switch that a default build would drop unseen.
  for (const [name, source] of sources(join(desktop, "src"), /\.tsx?$/)) {
    if (name.endsWith("slots.tsx")) continue;
    assert.doesNotMatch(
      source,
      /import\.meta\.(?:glob|env)|\/online\/|\bonline\b/i,
      name,
    );
  }
  // A default build emits only its entry script, and nothing in it refers to
  // that module.
  const out = mkdtempSync(join(tmpdir(), "hhh-slots-"));
  try {
    const vite = join(desktop, "node_modules/vite/bin/vite.js");
    const build = spawnSync(
      process.execPath,
      [vite, "build", "--outDir", out, "--emptyOutDir", "--logLevel", "error"],
      { cwd: desktop, encoding: "utf8" },
    );
    assert.equal(build.status, 0, build.stderr);
    const assets = readdirSync(join(out, "assets"));
    const scripts = assets.filter((name) => name.endsWith(".js"));
    assert.equal(scripts.length, 1, scripts.join(", "));
    assert.match(scripts[0], /^index-[\w-]+\.js$/);
    for (const name of assets) assert.doesNotMatch(name, /online/i, name);
    const entry = read(join(out, "assets", scripts[0]));
    assert.doesNotMatch(entry, /\bimport\(|online/);
    assert.equal(names.exec(entry)?.[0], undefined);
  } finally {
    rmSync(out, { recursive: true, force: true });
  }
});

// Identifiers of other installations and builds.
const names = /zone\.hhh|hhh\.zone|hhh\.official|HHH_TEST_|local-integration/i;
test("shared screens and their slots hold no other edition's names or wording", () => {
  // These sentences are about the device's own sign-in and user account.
  const device = [
    "로그인할 때 실행",
    "Launch at sign-in",
    "기록을 만든 Windows 또는 macOS 계정을 확인하세요.",
    "Check the Windows or macOS account used to make these records.",
    "기록을 만든 계정과 기기를 확인하세요.",
    "Check the original account and device.",
  ];
  const words =
    /\b(?:log[ -]?ins?|sign[ -]?(?:in|up)s?|publish\w*|shar(?:e|es|ed|ing)|feeds?|creators?|accounts?)\b|로그인|게시|공유|피드|크리에이터|계정/i;
  const components = /\b(?:Account|RestoreSession|Feed|Zone|Creator)\w*/;
  const screens = [
    "main.tsx",
    "App.tsx",
    "slots.tsx",
    "Journal.tsx",
    "SceneAlbum.tsx",
    "SessionApps.tsx",
    "WorkLog.tsx",
    "ProjectPanel.tsx",
    "Preferences.tsx",
    "Import.tsx",
    "Inspection.tsx",
    "RecordingSettings.tsx",
    "sceneError.ts",
    "log.ts",
  ].map((name) => join(desktop, "src", name));
  const tests = ["slots.test.ts", "__snapshots__/slots.test.ts.snap"].map(
    (name) => join(root, "tests", name),
  );
  for (const path of [...screens, ...tests]) {
    let source = read(path);
    for (const sentence of device) source = source.replaceAll(sentence, "");
    for (const pattern of [names, words, components])
      assert.equal(pattern.exec(source)?.[0], undefined, path);
  }
});
