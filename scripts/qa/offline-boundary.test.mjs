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
test("no account, remote delivery or network catalog in app sources", () => {
  for (const dir of [join(native, "src"), join(desktop, "src")]) {
    for (const name of readdirSync(dir, { recursive: true }).filter((f) =>
      /\.(rs|tsx?|mjs)$/.test(f),
    )) {
      const source = read(join(dir, name));
      const match =
        /\b(?:reqwest|publish_action|publish_session_apps|share_work|TcpListener|TcpStream|XMLHttpRequest|WebSocket|EventSource)\b|\bfetch\s*\(|\/v1\/(?:auth|sessions|app-catalog)|https:\/\/hhh\.zone(?:\/|["'])/.exec(
          source,
        );
      assert.equal(match?.[0], undefined, name);
    }
  }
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
  assert.match(src, /join\("hhh-offline"\)/);
  assert.doesNotMatch(src, /join\("hhh"\)/);
});
test("local session views have no destination or approval ID", () => {
  const src = read(join(native, "src/app_sessions/projection.rs"));
  assert.doesNotMatch(src, /target: &str|previewId/);
});
test("credential service and executable are separate from standard installations", () => {
  assert.match(
    read(join(root, "crates/core/src/vault.rs")),
    /hhh\.offline\.project\.v1/,
  );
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
