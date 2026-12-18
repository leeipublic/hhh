import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, existsSync } from "node:fs";
import { join } from "node:path";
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
    /^(?:reqwest|local-integration|offline-only)\s*=/m,
  );
});
const online =
  /\b(?:reqwest|publish_action|publish_session_apps|share_work|TcpListener|TcpStream|XMLHttpRequest|WebSocket|EventSource)\b|\bfetch\s*\(|\/v1\/(?:auth|sessions|app-catalog)|https:\/\/hhh\.zone(?:\/|["'])/;
const sources = (dir, pattern) =>
  readdirSync(dir, { recursive: true })
    .filter((f) => pattern.test(f))
    .map((name) => [join(dir, name), read(join(dir, name))]);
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
    assert.ok(
      edition.includes(`pub const ${name}: &str = "${value}";`),
      name,
    );
  }
  assert.match(
    edition,
    /\bEdition \{\s*keychain_service: \$crate::KEYCHAIN_SERVICE,\s*records_folder: \$crate::RECORDS_FOLDER,\s*\}/,
  );
  assert.doesNotMatch(
    read(join(root, "crates/edition/Cargo.toml")),
    /^\[(?:target\..*\.)?dependencies\]/m,
  );
  // Both binaries install this edition first, from the one macro. Only the
  // desktop test helper installs another, the test edition.
  for (const file of [
    join(root, "crates/cli/src/main.rs"),
    join(native, "src/main.rs"),
  ]) {
    assert.match(
      read(file),
      /fn main\(\) -> (?:std::process::)?ExitCode \{\s*(?:\/\/[^\n]*\s*)*if let Err\(message\) = hhh_core::edition::install\(hhh_edition::edition!\(\)\)/,
      file,
    );
  }
  const installs = [];
  for (const dir of [join(root, "crates/cli/src"), join(native, "src")]) {
    for (const name of readdirSync(dir, { recursive: true }).filter((f) =>
      f.endsWith(".rs"),
    )) {
      const source = read(join(dir, name));
      assert.doesNotMatch(source, /\bEdition\s*\{/, name);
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
    "main.rs: hhh_edition::edition!()",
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
    /pub fn run\(\) \{\s*let context = tauri::generate_context!\(\);\s*if let Some\(message\) = edition_mismatch\(&context\.config\(\)\.identifier\) \{\s*refuse_to_start\(message\);\s*\}\s*tauri::Builder::default\(\)/,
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
