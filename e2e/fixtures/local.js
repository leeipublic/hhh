// Synthetic data only. This host never calls native code or a server.
// Options come from window.__hhhFixture, set by e2e/fixtures/test.ts before
// this script runs. `sharing: true` adds the sharing flag to the state, as a
// host built with sharing reports it; otherwise the field is absent.
(() => {
  const options = window.__hhhFixture ?? {};
  const base = new Date().setHours(15, 30, 0, 0);
  const large = location.search.includes("large");
  const rows = Array.from({ length: large ? 10000 : 4 }, (_, i) => {
    const image = i % 4 === 1;
    return {
      id: i + 1,
      epoch: 1,
      relative: image ? "봄의 표지.psd" : "여행 원고.docx",
      previous: i === 2 ? 1 : i === 3 ? 3 : null,
      record: {
        observed_at: new Date(base - 3600000 + i * 80000).toISOString(),
        observation: {
          source: "local_snapshot",
          format: image ? "psd" : "docx",
          state: i < 2 ? "baseline" : "changed",
          metrics: image
            ? { layers: 4 }
            : { characters: i === 0 ? 20 : i === 2 ? 19 : 51 },
          changes:
            i === 2
              ? { characters_removed: 1 }
              : i === 3
                ? { characters_added: 32 }
                : undefined,
        },
      },
    };
  });
  if (location.search === "?regions") {
    rows[3] = {
      ...rows[3],
      relative: rows[1].relative,
      previous: 2,
      local_changes: {
        composite_changed: true,
        tiles_changed: 1,
        tiles_total: 4,
      },
      record: {
        ...rows[3].record,
        observation: {
          ...rows[1].record.observation,
          state: "changed",
          changes: { layers_net_change: 0, mask_changed: false },
        },
      },
    };
  }
  if (location.search === "?optional") {
    for (const index of [1, 3]) {
      rows[index] = {
        ...rows[index],
        previous: index === 3 ? 2 : null,
        relative: "봄.blend",
        record: {
          ...rows[index].record,
          observation: {
            source: "local_snapshot",
            format: "blend",
            state: index === 3 ? "changed" : "baseline",
            limits: ["unsupported", "format_unconfirmed"],
          },
        },
      };
    }
    rows[3].previous = 3;
    rows[3].detail_v2 = {
      state: "compared",
      basis: 3,
      revision: 0,
      source: "live",
      facts: { optional_format_blend: 1, optional_block_data_changed: 1 },
    };
    rows[2] = {
      ...rows[3],
      id: 3,
      previous: 2,
      record: { ...rows[3].record, observed_at: rows[2].record.observed_at },
      detail_v2: { ...rows[3].detail_v2, basis: 1 },
    };
  }
  const history = Array.from({ length: large ? 1000 : 11 }, (_, i) => {
    const at = base - 3600000 - 86400000 * i;
    return {
      id: "s" + i,
      project: "p",
      title: ["봄 여행 원고 다듬기", "표지 시안", "목차 정리"][i] || "",
      parts: [
        { at, to: at + 920000, kind: "running" },
        { at: at + 920000, to: at + 1220000, kind: "manual" },
        { at: at + 1220000, to: at + 2920000, kind: "running" },
      ],
      state: "ended",
      rows: large
        ? Array.from({ length: 10 }, (_, k) => i * 10 + k + 1)
        : i
          ? []
          : [1, 2, 3, 4],
      apps: false,
      captures: i ? [] : ["seg"],
    };
  });
  let active,
    mode = "ask",
    settings = { enabled: false, resume: true, minutes: 5 },
    revision = 1,
    last = Date.now(),
    login = false,
    // The person stopped apps for the open session; only a resume that asks
    // for apps turns them back on.
    stopped = false;
  // Mirrors the host: "never" wins, then the screen's answer, then a stop
  // for this session, then "always" adds apps and "ask" keeps the earlier one.
  function resumeApps(answer) {
    if (mode === "never" && answer?.enabled) throw "consent_changed";
    active.apps =
      mode !== "never" &&
      (answer
        ? !!answer.enabled
        : !stopped && (mode === "always" || active.apps));
    if (active.apps) stopped = false;
  }
  function phase(next) {
    const t = Date.now();
    active.parts.at(-1).to = t;
    active.state = next;
    if (next === "ended") {
      history.unshift(active);
      active = null;
    } else active.parts.push({ at: t, to: t, kind: next });
    revision++;
  }
  for (const name of ["keydown", "pointermove", "pointerdown"])
    document.addEventListener(name, () => {
      last = Date.now();
      if (active?.state === "auto" && settings.resume) {
        resumeApps();
        phase("running");
      }
    });
  const apps = [{ name: "Pages" }, { name: "Safari" }, { name: "Finder" }];
  window.__TAURI_INTERNALS__ = {
    invoke: async (cmd, v = {}) => {
      if (cmd === "state") {
        if (active) {
          active.parts.at(-1).to = Date.now();
          if (
            active.state === "running" &&
            settings.enabled &&
            Date.now() - last >= settings.minutes * 60000
          )
            phase("auto");
        }
        const tracking = active?.state === "running",
          running = tracking && active.apps;
        const elapsed = active ? Date.now() - active.parts.at(-1).at : 0;
        return structuredClone({
          projects: [
            {
              id: "p",
              name: "봄의 기록",
              tracking,
              rows,
              pending: 0,
              scopeRevision: 0,
            },
          ],
          apps,
          ...(options.sharing === true ? { sharing: true } : {}),
          autostart: login,
          journal: {
            active: active ? { p: active } : {},
            settings,
            revision,
            supported: true,
            error: false,
          },
          appRecording: {
            mode,
            available: true,
            active: running ? ["p"] : [],
            live: running
              ? {
                  p: {
                    id: "live",
                    startedAt: Date.now() - elapsed,
                    end: elapsed,
                    lastGood: elapsed,
                    age: 0,
                    count: 3,
                    reason: null,
                    apps: apps.map((a, i) => ({
                      ...a,
                      id: i,
                      open: true,
                      running: elapsed,
                      active: i === 0 ? elapsed : 0,
                      foreground: i === 0 ? elapsed : 0,
                      front: i === 0,
                    })),
                  },
                }
              : {},
          },
        });
      }
      if (cmd === "project_files")
        return v.folder != null
          ? {
              entries: [...new Set(rows.map((r) => r.relative))].map(
                (name) => ({ name, supported: true, folder: false }),
              ),
              more: false,
            }
          : { candidates: 2, formats: ["DOCX", "PSD"], checked: 2 };
      if (cmd === "work_history") return structuredClone(history);
      if (cmd === "list_app_sessions") return [];
      if (cmd === "preview_session_apps")
        return {
          startedAt: base - 3600000,
          active: { 1: 462000 },
          payload: {
            scope: "local",
            observedUntilMs: 920000,
            gaps: [],
            apps: [
              {
                id: 1,
                name: "Pages",
                category: "general",
                running: [[0, 920000]],
                foreground: [[0, 720000]],
              },
            ],
          },
        };
      if (cmd === "start_tracking") {
        last = Date.now();
        active = {
          id: String(last),
          project: "p",
          title: "",
          state: "running",
          parts: [{ at: last, to: last, kind: "running" }],
          // No saves while it runs; e2e/fixtures/test.ts says which specs
          // rely on that.
          rows: [],
          captures: [],
          apps: !!v.apps?.enabled,
        };
        stopped = false;
        revision++;
        if (v.apps?.remember) mode = active.apps ? "always" : "never";
        return;
      }
      if (cmd === "pause_tracking") return phase("manual");
      if (cmd === "work_action") {
        if (v.kind === "settings") settings = v.settings;
        else if (v.kind === "rename") {
          [active, ...history].find((s) => s?.id === v.session).title = v.title;
          revision++;
        } else {
          if (v.kind === "resume") resumeApps(v.apps);
          phase(v.kind === "resume" ? "running" : "ended");
        }
        return;
      }
      if (cmd === "set_app_recording_preference") {
        mode = v.mode;
        // "never" also stops apps being recorded now.
        if (mode === "never" && active) active.apps = false;
        return;
      }
      if (cmd === "set_autostart") {
        login = v.enabled;
        return;
      }
      if (cmd === "stop_session_apps") {
        active.apps = false;
        stopped = true;
        return;
      }
      if (cmd === "export_record") return window.savedRow(v);
      if (cmd === "choose_folder") return "p";
      throw "offline";
    },
  };
})();
