import { t as localize } from "./i18n.js";
import { invoke } from "@tauri-apps/api/core";
import { useState, useEffect, useRef } from "react";
import type { Project, Session, Snapshot } from "./log";
import "./recordingIndex.css";

import {
  readChoices,
  noWindow,
  summary as optionSummary,
  type RecordingPreferences,
} from "./recordOptions";
import { AskApps, type Choice } from "./RecordingSettings";
import {
  decideStart,
  resumeChoice,
  unavailableReason,
} from "./recordingChoice";
import { unionMs } from "./log";
import { useSlots } from "./slots";
type Kind = "start" | "resume" | "pause" | "stop";
export function occupiedPeer(p: Project, projects: Project[]) {
  return p.recordingPeers?.length
    ? projects.find(
        (other) =>
          p.recordingPeers?.includes(other.id) &&
          (other.tracking || other.index?.ticket || other.importState?.running),
      )
    : undefined;
}

export function useBatch(
  data: Snapshot,
  disabled: boolean,
  excluded: Record<string, string>,
  refresh: () => Promise<void>,
  clear: (ids: string[]) => void,
  notify: (code?: string) => void,
) {
  const { beforeStart } = useSlots();
  const [selection, choose] = useState<string[] | null>(null),
    [running, setRunning] = useState(""),
    [failures, errors] = useState<Record<string, Kind>>({});
  const [confirm, ask] = useState<{
    kind: Kind;
    targets: Project[];
    sessions: Record<string, Session>;
    plans?: Record<string, RecordingPreferences>;
  }>();
  const lock = useRef(false),
    opener = useRef<HTMLElement | null>(null);
  const sessions = data.journal?.active ?? {},
    all = Object.values(sessions);
  const selected = data.projects.filter((p) => selection?.includes(p.id));
  const targets = (kind: Kind) =>
    selected.filter((p) => {
      if (p.index?.ticket) return false;
      const a = sessions[p.id];
      return kind === "start"
        ? !a && !p.tracking
        : !!a &&
            (kind === "stop" ||
              (kind === "pause"
                ? a.state === "running"
                : a.state !== "running"));
    });
  function overlaps(kind: Kind) {
    if (kind !== "start" && kind !== "resume") return false;
    const list = targets(kind);
    return list.some(
      (p) =>
        occupiedPeer(p, data.projects) ||
        p.recordingPeers?.some((id) => list.some((other) => other.id === id)),
    );
  }
  const close = () => {
    choose(null);
    ask(undefined);
    errors({});
  };
  useEffect(() => {
    // The start question is a dialog that closes on Escape by itself.
    if (!selection || (confirm?.kind === "start" && !data.recordingChoices))
      return;
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        close();
      }
    };
    window.addEventListener("keydown", escape, true);
    return () => window.removeEventListener("keydown", escape, true);
  }, [selection, confirm?.kind]);
  const apps = data.appRecording;
  const startMode = decideStart(apps);
  async function run(
    kind: Kind,
    list: Project[],
    snapshot: Record<string, Session>,
    choice: Choice = { enabled: false, remember: false },
    plans?: Record<string, RecordingPreferences>,
  ) {
    if (lock.current || disabled || (kind === "start" && startMode === "wait"))
      return;
    // A run that begins clears an earlier notice, as other commands do.
    notify();
    lock.current = true;
    ask(undefined);
    const request = crypto.randomUUID();
    try {
      const before = (kind === "start" || kind === "resume") && beforeStart;
      if (
        before &&
        !(await before({ projectIds: list.map((p) => p.id), kind }))
      )
        return;
      for (const p of list) {
        setRunning(p.id);
        try {
          const plan = plans?.[p.id];
          await invoke("recording_item", {
            item: {
              request,
              kind,
              id: p.id,
              session: snapshot[p.id]?.id ?? null,
              revision: p.scopeRevision ?? 0,
              exclusions: (excluded[p.id] ?? "").split("\n").filter(Boolean),
              ...(plan && {
                plan: {
                  owner: plan.owner,
                  revision: plan.revision,
                  options: plan.options,
                },
              }),
              apps: plan
                ? { enabled: plan.options.apps, remember: false }
                : kind === "resume"
                  ? (resumeChoice(apps, !!snapshot[p.id]?.apps) ?? null)
                  : choice,
            },
          });
          errors((prev) => {
            const copy = { ...prev };
            delete copy[p.id];
            return copy;
          });
          if (kind === "start") clear([p.id]);
        } catch {
          errors((prev) => ({ ...prev, [p.id]: kind }));
        }
        await refresh().catch(() => {});
      }
    } finally {
      setRunning("");
      lock.current = false;
    }
  }
  useEffect(() => {
    if (
      !data.recordingChoices ||
      !confirm ||
      confirm.plans ||
      (confirm.kind !== "start" && confirm.kind !== "resume")
    )
      return;
    let current = true;
    void Promise.all(
      confirm.targets.map(async (p) => {
        const pref = await readChoices(p.id);
        const live = confirm.sessions[p.id];
        const options = noWindow(
          live
            ? (pref.active ?? { ...pref.options, apps: live.apps })
            : pref.options,
        );
        return [p.id, { ...pref, options }] as const;
      }),
    ).then(
      (entries) => {
        if (current) ask({ ...confirm, plans: Object.fromEntries(entries) });
      },
      () => {
        if (current) {
          ask(undefined);
          notify("consent_changed");
        }
      },
    );
    return () => {
      current = false;
    };
  }, [data.recordingChoices, confirm]);
  function begin(kind: Kind, list: Project[]) {
    if (
      kind === "stop" ||
      (kind === "start" && startMode === "ask") ||
      (data.recordingChoices && (kind === "start" || kind === "resume"))
    ) {
      opener.current = document.activeElement as HTMLElement | null;
      ask({ kind, targets: list, sessions });
    } else
      void run(kind, list, sessions, {
        enabled: startMode === "include",
        remember: false,
      });
  }
  const count = all.filter((s) => s.state === "running").length;
  const names = {
    start: localize("recordingIndex.startRecording"),
    pause: localize("recordingIndex.pause"),
    resume: localize("recordingIndex.resume"),
    stop: localize("recordingIndex.end"),
  };
  const busy = !!running || disabled;
  const toggle = () => (selection ? close() : choose([]));
  const label = selection
    ? localize("recordingIndex.done")
    : localize("recordingIndex.selectProjects");
  const tools = data.journal && data.projects.length > 0 && (
    <div className="selectTools">
      {selection ? (
        <small role="status">
          {selected.length} {localize("recordingIndex.selected")}
        </small>
      ) : (
        all.length > 0 && (
          <small title={localize("recordingIndex.combinedTimeOfOpenSessions")}>
            {count} {localize("recordingIndex.live")} ·{" "}
            {Math.floor(unionMs(all) / 60000)}
            {localize("recordingIndex.min")}
          </small>
        )
      )}
      <button
        aria-label={label}
        title={label}
        aria-pressed={!!selection}
        onClick={toggle}
      >
        <svg
          aria-hidden="true"
          width="17"
          height="17"
          viewBox="0 0 20 20"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="round"
          strokeLinejoin="round"
        >
          {selection ? (
            <path d="m5 5 10 10M15 5 5 15" />
          ) : (
            <path d="m2 6 2 2 3-4M10 6h8M2 14l2 2 3-4M10 14h8" />
          )}
        </svg>
      </button>
    </div>
  );
  const footer = selection && selected.length > 0 && (
    <div className="projectActions">
      {selected.some((p) => p.index?.ticket) && (
        <small role="status">
          {localize("recordingIndex.startingAfterIndexing")} ·{" "}
          {selected.filter((p) => p.index?.ticket).length}
        </small>
      )}
      {!data.recordingChoices && confirm?.kind === "start" && (
        <AskApps
          trial={apps?.localTrial}
          busy={busy}
          targets={confirm.targets.map((p) => p.name)}
          choose={(choice) => {
            ask(undefined);
            requestAnimationFrame(() => opener.current?.focus());
            if (!choice) return;
            // The answer was given for the mode and folders shown when asked.
            const changed =
              startMode !== "ask" ||
              confirm.targets.some(
                (t) =>
                  data.projects.find((p) => p.id === t.id)?.scopeRevision !==
                  t.scopeRevision,
              );
            if (changed) notify("consent_changed");
            else void run("start", confirm.targets, confirm.sessions, choice);
          }}
        />
      )}
      {data.recordingChoices &&
      confirm &&
      (confirm.kind === "start" || confirm.kind === "resume") ? (
        <div className="confirmList">
          {confirm.targets.map((p) => (
            <div key={p.id}>
              <strong>{p.name}</strong> ·{" "}
              {confirm.plans
                ? optionSummary(confirm.plans[p.id].options)
                : localize("recordingIndex.loading")}
            </div>
          ))}
          <small>{localize("recordStart.batch")}</small>
          <button onClick={() => ask(undefined)}>
            {localize("recordingIndex.cancel")}
          </button>
          <button
            className="solid"
            disabled={busy || !confirm.plans}
            onClick={() =>
              void run(
                confirm.kind,
                confirm.targets,
                confirm.sessions,
                undefined,
                confirm.plans,
              )
            }
          >
            {names[confirm.kind]}
          </button>
        </div>
      ) : confirm?.kind === "stop" ? (
        <div className="confirmList">
          <strong>{confirm.targets.map((p) => p.name).join(", ")}</strong>
          <button
            disabled={busy}
            onClick={() => run("stop", confirm.targets, confirm.sessions)}
          >
            {localize("recordingIndex.endTheseSessions")}
          </button>
          <button onClick={() => ask(undefined)}>
            {localize("recordingIndex.cancel")}
          </button>
        </div>
      ) : (
        <div className="batchActions">
          {(overlaps("start") || overlaps("resume")) && (
            <small role="status">
              {localize("recordingIndex.recordOverlappingFoldersOneAtATime")}
            </small>
          )}
          {apps &&
            !apps.available &&
            apps.mode !== "never" &&
            targets("start").length > 0 && (
              <small role="status">
                {localize("recordingIndex.onlyFilesWillBeRecorded")}
                {unavailableReason(apps)}
              </small>
            )}
          {(["start", "pause", "resume", "stop"] as Kind[]).map((k) => {
            const list = targets(k);
            if (!list.length) return null;
            return (
              <button
                key={k}
                data-action={k}
                disabled={
                  busy ||
                  overlaps(k) ||
                  !list.length ||
                  (k === "start" && startMode === "wait")
                }
                onClick={() => begin(k, list)}
                aria-label={localize("recordingIndex.nameskLengthProjects", {
                  length: String(list.length),
                  namesk: String(names[k]),
                })}
              >
                {names[k]} ({list.length})
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
  function checkbox(p: Project) {
    if (!selection) return null;
    return (
      <input
        type="checkbox"
        className="projectTick"
        aria-label={localize("recordingIndex.selectForRecording") + p.name}
        checked={selection.includes(p.id)}
        disabled={!!confirm || busy}
        onChange={() =>
          choose(
            selection.includes(p.id)
              ? selection.filter((id) => id !== p.id)
              : [...selection, p.id],
          )
        }
      />
    );
  }
  function signal(p: Project) {
    const state = p.index?.state;
    const [kind, description] = p.tracking
      ? ["recordingSignal", localize("recordingIndex.recording")]
      : state === "failed"
        ? ["indexFailed", localize("recordingIndex.indexingFailed")]
        : p.index?.ticket
          ? ["spin", localize("recordingIndex.startingAfterIndexing")]
          : state === "queued" || state === "indexing"
            ? [
                "spin",
                state === "queued"
                  ? localize("recordingIndex.waitingToIndex")
                  : localize("recordingIndex.indexing"),
              ]
            : sessions[p.id]
              ? ["paused", localize("recordingIndex.paused")]
              : [];
    return kind ? (
      <span
        role="img"
        className={"projectSignal " + kind}
        aria-label={description}
        title={description}
      >
        {kind === "indexFailed" ? "!" : kind === "paused" ? "Ⅱ" : null}
      </span>
    ) : null;
  }
  function status(p: Project) {
    const fail = failures[p.id];
    return (
      selection &&
      fail && (
        <small className="batchState">
          <button disabled={busy || !!confirm} onClick={() => begin(fail, [p])}>
            {localize("recordingIndex.needsAttentionRetry")}
          </button>
        </small>
      )
    );
  }
  return { tools, footer, checkbox, status, signal, busy: !!running };
}
import {
  checkedHistory,
  checkedReport,
  mergeReport,
  type Report,
  type Policy,
} from "./changeReport";
import type { LocalChoice, LocalFileDetail } from "./log";
import { localFileText } from "./workSummary";
// Formats that may get a local-only comparison, never on by default.
const PROJECT_FORMATS = ["ai", "clip", "dwg", "blend", "prproj", "rpp"];
const LOCAL_FORMATS = [
  ...PROJECT_FORMATS,
  "txt",
  "md",
  "png",
  "svg",
  "cmc",
  "ase",
  "aseprite",
  "ora",
  "hwp",
  "gd",
  "tres",
  "sketch",
];
type Detailed = Report & { local?: LocalChoice };
// A superseded or unresponsive read must not hold the per-project queue.
// The native operation can finish later. Only the winning response is used.
// Never time out and replay a mutation: its result could already be committed.
async function bounded<T>(request: Promise<T>, signal: AbortSignal) {
  let timeout: number | undefined;
  let cancel: () => void = () => {};
  const deadline = new Promise<never>((_, reject) => {
    cancel = () => reject(new Error("index_report"));
    signal.addEventListener("abort", cancel);
    timeout = window.setTimeout(cancel, 15000);
  });
  try {
    return await Promise.race([request, deadline]);
  } finally {
    clearTimeout(timeout);
    signal.removeEventListener("abort", cancel);
  }
}
// The auxiliary results are invalid as soon as their query changes.
// Keep the two retries independent of polling and of writes.
function useLookup<T>(key: string | undefined, read: () => Promise<T>) {
  const [result, setResult] = useState<{
    key: string;
    value?: T;
    error?: boolean;
  }>();
  const [attempt, retry] = useState(0);
  useEffect(() => {
    setResult(undefined);
    if (key === undefined) return;
    const c = new AbortController();
    void bounded(read(), c.signal)
      .then((value) => {
        if (!c.signal.aborted) setResult({ key, value });
      })
      .catch(() => {
        if (!c.signal.aborted) setResult({ key, error: true });
      });
    return () => c.abort();
  }, [key, attempt]);
  return {
    value: result?.key === key ? result?.value : undefined,
    error: result?.key === key && result?.error,
    retry: () => retry((n) => n + 1),
  };
}
export function OtherFiles({
  choices: unified,
  edit,
  p,
  active,
  checked,
  refresh,
}: {
  p: Project;
  active?: Session;
  choices?: boolean;
  edit?: (focus: "other") => void;
  checked?: number;
  refresh: () => void;
}) {
  const latest = useRef<{ key: string; data: Report } | undefined>(undefined);
  const queue = useRef(Promise.resolve());
  const [resumed, resume] = useState(0);
  useEffect(() => {
    const change = () => {
      if (!document.hidden) resume((n) => n + 1);
    };
    document.addEventListener("visibilitychange", change);
    return () => document.removeEventListener("visibilitychange", change);
  }, []);
  const [retire, confirmRetire] = useState(false),
    [reinclude, include] = useState(false);
  const [report, set] = useState<Detailed>(),
    [erasing, erase] = useState<string>(),
    [deleted, deletedFormat] = useState<string>(),
    [showAll, setShowAll] = useState(false),
    [uncertain, warn] = useState(false),
    [open, expand] = useState(false),
    [error, fail] = useState(false),
    [busy, block] = useState(false);
  const [day, date] = useState(""),
    [kind, filter] = useState(""),
    [sid, session] = useState(""),
    [pages, page] = useState<number[]>([]),
    [revision, reload] = useState(0);
  const writing = useRef(false);
  const mutation = useRef<AbortController | undefined>(undefined);
  useEffect(() => () => mutation.current?.abort(), []);
  const labels: Record<string, string> = {
    added: localize("recordingIndex.added"),
    changed: localize("recordingIndex.changed"),
    deleted: localize("recordingIndex.deleted"),
    moved: localize("recordingIndex.moved"),
    unknown: localize("recordingIndex.unverified"),
  };
  const args = { id: p.id, revision: p.scopeRevision ?? 0 };
  // A failed check keeps its last inventory, but nothing is scanning.
  const scanning = p.inventory?.scanning && p.index?.state !== "failed";
  const progress = scanning
    ? p.inventory?.counts.checked
    : p.tracking
      ? undefined
      : checked;
  const history = useLookup(
    open
      ? JSON.stringify([p.id, p.scopeRevision, active?.id, resumed])
      : undefined,
    async () =>
      checkedHistory(
        await invoke<Session[]>("work_history", { id: p.id }),
        p.id,
      ),
  );
  useEffect(() => {
    if (busy) return;
    const controller = new AbortController();
    const key = JSON.stringify([
      p.id,
      p.scopeRevision,
      day,
      kind,
      sid,
      revision,
    ]);
    let disposed = false,
      timer: number;
    // WebKit may already be hidden on mount. Only background polling
    // depends on visibility, never an initial read, filter, or retry.
    const load = (poll = false) => {
      queue.current = queue.current.then(async () => {
        if (disposed || (poll && document.hidden)) return;
        const base =
          latest.current?.key === key ? latest.current.data : undefined;
        const cursor = base?.through;
        const past = pages.length > 0;
        const start = new Date(day + "T00:00:00");
        try {
          const v = checkedReport(
            await bounded(
              invoke<Detailed>("index_report", {
                ...args,
                query: {
                  summaryOnly: !open,
                  ...(open && cursor !== undefined
                    ? past
                      ? { pageOnly: true, through: cursor }
                      : { after: cursor }
                    : {}),
                  kind: kind || null,
                  session: sid || null,
                  before: pages.at(-1),
                  ...(day && {
                    from: start.getTime(),
                    until: start.setDate(start.getDate() + 1),
                  }),
                },
              }),
              controller.signal,
            ),
          );
          if (!disposed) {
            if (
              (v.mode === "delta" || v.mode === "page") &&
              (!open || !base || past !== (v.mode === "page"))
            )
              throw new Error("cursor");
            const result = open && base ? mergeReport(base, v) : v;
            if (open && !past) latest.current = { key, data: result };
            if (past && cursor !== undefined && v.mode === "full") {
              latest.current = undefined;
              page([]);
            }
            set(result);
            fail(false);
          }
        } catch {
          if (!disposed) {
            latest.current = undefined;
            if (past) page([]);
            fail(true);
          }
          return;
        }
        if (!disposed && !document.hidden && p.tracking && open && !past)
          timer = window.setTimeout(() => load(true), 3000);
      });
    };
    void load();
    return () => {
      disposed = true;
      controller.abort();
      clearTimeout(timer);
    };
  }, [
    open,
    resumed,
    busy,
    p.id,
    p.scopeRevision,
    p.tracking,
    scanning,
    kind,
    sid,
    pages,
    day,
    revision,
    checked === undefined,
  ]);
  // Per-folder candidates read the whole index once, so not on every poll.
  const tracking = report?.policy.enabled === true;
  useEffect(() => {
    if (!open) {
      erase(undefined);
      deletedFormat(undefined);
      setShowAll(false);
    }
  }, [open]);
  const folders = useLookup(
    open && !busy
      ? JSON.stringify([p.id, p.scopeRevision, tracking, revision])
      : undefined,
    async () => {
      const v = checkedReport(
        await invoke<Detailed>("index_report", {
          ...args,
          query: { summaryOnly: true, localCandidates: true },
        }),
      );
      if (!v.local?.candidates) throw new Error("candidates");
      return v.local.candidates;
    },
  );
  const candidates = folders.value;
  const update = async (query: {
    reset?: boolean;
    policy?: Policy;
    eraseLocal?: string;
    local?: { formats: string[] };
  }) => {
    if (writing.current) return;
    writing.current = true;
    block(true);
    const controller = new AbortController();
    mutation.current = controller;
    let expired = false;
    const reconcile = () => {
      latest.current = undefined;
      page([]);
      reload((n) => n + 1);
      if (!query.reset) refresh();
    };
    try {
      await queue.current;
      if (controller.signal.aborted) return;
      const request = invoke<Report>("index_report", {
        ...args,
        query: { ...query, summaryOnly: true },
      });
      // A timeout only ends our wait. A late commit invalidates the read
      // cache, but must never replay the write or install an old response.
      void request
        .finally(() => {
          if (expired && !controller.signal.aborted) reconcile();
        })
        .catch(() => {});
      const v = checkedReport(await bounded(request, controller.signal));
      if (controller.signal.aborted) return;
      if (
        query.policy &&
        (v.policy.enabled !== query.policy.enabled ||
          v.policy.skip !== query.policy.skip)
      )
        throw new Error("policy");
      if (
        query.local &&
        (!v.local ||
          v.local.formats.length !== query.local.formats.length ||
          query.local.formats.some((f) => !v.local?.formats.includes(f)))
      )
        throw new Error("formats");
      erase(undefined);
      deletedFormat(query.eraseLocal);
      set(v);
      warn(false);
    } catch {
      expired = true;
      if (!controller.signal.aborted) {
        warn(true);
        set(undefined);
        deletedFormat(undefined);
      }
    } finally {
      writing.current = false;
      if (!controller.signal.aborted) {
        reconcile();
        block(false);
      }
    }
  };
  const policy = report?.policy ?? { enabled: false, skip: true };
  const formats = report?.local?.formats ?? [];
  const choices = LOCAL_FORMATS.filter(
    (f) =>
      unified ||
      policy.enabled ||
      PROJECT_FORMATS.includes(f) ||
      formats.includes(f),
  ).map((format) => ({
    format,
    found: candidates?.reduce((n, c) => n + (c.counts[format] ?? 0), 0),
  }));
  const suggested = choices.filter(
    ({ format, found }) => found || formats.includes(format),
  );
  const summary = report?.summary;
  const locked = !!p.index?.ticket || p.tracking;
  const unavailable = p.inventory?.untrackedOther ?? 0;
  const skipped = p.inventory?.skipped ?? 0,
    tracked = p.inventory?.byteTrackedSkipped;
  const title = localize("recordingIndex.trackChangesToOtherFiles");
  return (
    <div className="otherFiles">
      <ComparisonSettings key={p.id} projectId={p.id} refresh={refresh} />
      {!p.tracking && progress != null && summary && (
        <small>
          {localize("recordingIndex.previousIndex")} ·{" "}
          {summary.counts.checked.toLocaleString()} ·{" "}
          {new Date(summary.at).toLocaleString()}
        </small>
      )}
      {progress != null && (
        <small role="status">
          {p.tracking
            ? localize("recordingIndex.recordingCheckingExistingFiles")
            : localize("recordingIndex.checkingFiles")}{" "}
          · {progress.toLocaleString()}
        </small>
      )}
      <div className="byteChoice">
        <strong>{title}</strong>
        {unified ? (
          <button
            disabled={!edit || locked || busy}
            onClick={() => edit?.("other")}
          >
            {localize("recordStart.edit")}
          </button>
        ) : report ? (
          <button
            type="button"
            role="switch"
            aria-checked={policy.enabled}
            aria-label={title}
            disabled={busy || locked}
            onClick={() =>
              update({ policy: { ...policy, enabled: !policy.enabled } })
            }
          >
            <span />
          </button>
        ) : (
          !error && <span>{localize("recordingIndex.loading")}</span>
        )}
      </div>
      <small>
        {localize("recordingIndex.trackAdditionsDeletionsEditsAndSizeChanges")}
      </small>
      {!unified && report && !policy.enabled && (
        <small>
          {localize("recordingIndex.onlySupportedFilesAreBeingAnalyzed")}
        </small>
      )}
      {policy.enabled && unavailable > 0 && (
        <small role="status">
          {localize("recordingIndex.untracked", {
            count: unavailable,
            shown: String(unavailable.toLocaleString()),
          })}
        </small>
      )}
      {policy.enabled && skipped > 0 && tracked !== undefined && (
        <small>
          {p.tracking
            ? localize(
                "recordingIndex.trackingTrackedOfSkippedFilesSkippedDuring",
                { skipped: String(skipped), tracked: String(tracked) },
              )
            : localize("recordingIndex.willTrackTrackedOfSkippedSkippedFiles", {
                skipped: String(skipped),
                tracked: String(tracked),
              })}
        </small>
      )}
      {locked && (
        <small>
          {localize("recordingIndex.pauseRecordingOrCancelThePendingStart")}
        </small>
      )}
      {uncertain && (
        <div role="alert">
          {localize("recordingIndex.writeUnknown")}{" "}
          <button
            disabled={busy}
            onClick={() => {
              warn(false);
              reload((n) => n + 1);
            }}
          >
            {localize("recordingIndex.retry")}
          </button>
        </div>
      )}
      {error && (
        <div role="alert">
          {localize("recordingIndex.couldnTVerifySettings")}{" "}
          <button onClick={() => reload((n) => n + 1)}>
            {localize("recordingIndex.retry")}
          </button>
        </div>
      )}
      <details onToggle={(e) => expand(e.currentTarget.open)}>
        <summary>
          {localize("recordingIndex.changesAndExcludedFolders")}
        </summary>
        {folders.error && (
          <div role="alert">
            {localize("recordingIndex.folderError")}{" "}
            <button onClick={folders.retry}>
              {localize("recordingIndex.retry")}
            </button>
          </div>
        )}
        {history.error && (
          <div role="alert">
            {localize("recordingIndex.historyError")}{" "}
            <button onClick={history.retry}>
              {localize("recordingIndex.retry")}
            </button>
          </div>
        )}
        {(unified || policy.enabled) && (
          <label>
            <input
              type="checkbox"
              disabled={busy || !!p.index?.ticket || p.tracking}
              checked={policy.skip}
              onChange={() =>
                update({ policy: { ...policy, skip: !policy.skip } })
              }
            />
            {localize("recordingIndex.skipInOtherFiles")} · .git, node_modules,
            .cache, __pycache__{" "}
            {summary && "(" + summary.suggested + " · " + summary.bytes + " B)"}
          </label>
        )}
        {report?.local && (
          <div
            className="localFormats"
            role="group"
            aria-label={localize("recordingIndex.closerComparisonOnThisDevice")}
          >
            <strong>
              {localize("recordingIndex.closerComparisonOnThisDevice")}
            </strong>
            <small>
              {localize("formats.optIn")}{" "}
              {unified
                ? localize("recordStart.otherFormats")
                : !policy.enabled && localize("formats.others")}
            </small>
            <div className="formatChoices">
              {(showAll ? choices : suggested).map(({ format: f, found }) => {
                return (
                  <label key={f} title={"." + f}>
                    <input
                      type="checkbox"
                      disabled={busy || locked || erasing !== undefined}
                      checked={formats.includes(f)}
                      onChange={() =>
                        update({
                          local: {
                            formats: formats.includes(f)
                              ? formats.filter((x) => x !== f)
                              : [...formats, f],
                          },
                        })
                      }
                    />
                    .{f}
                    {found !== undefined && " · " + found.toLocaleString()}
                  </label>
                );
              })}
            </div>
            {(suggested.length < choices.length ||
              showAll ||
              (!unified && !policy.enabled)) && (
              <button
                type="button"
                aria-expanded={showAll}
                onClick={() => {
                  erase(undefined);
                  setShowAll((v) => !v);
                }}
              >
                {showAll
                  ? localize("recordingIndex.showLess")
                  : localize("recordingIndex.showAll")}
              </button>
            )}
            {formats.includes("hwp") && (
              <small>{localize("formats.hwpNotice")}</small>
            )}
            {erasing === undefined &&
              LOCAL_FORMATS.some((f) => !formats.includes(f)) && (
                <button
                  type="button"
                  disabled={busy || locked}
                  onClick={() => {
                    erase("");
                    deletedFormat(undefined);
                  }}
                >
                  {localize("formats.erase")}
                </button>
              )}
            {erasing !== undefined && (
              <div className="eraseFormat">
                <select
                  aria-label={localize("formats.choose")}
                  value={erasing}
                  disabled={busy || locked}
                  onChange={(e) => erase(e.target.value)}
                >
                  <option value="">{localize("formats.choose")}</option>
                  {LOCAL_FORMATS.filter((f) => !formats.includes(f)).map(
                    (f) => (
                      <option key={f} value={f}>
                        .{f}
                      </option>
                    ),
                  )}
                </select>
                <small>{localize("formats.eraseHint")}</small>
                <button
                  type="button"
                  onClick={() => erase(undefined)}
                  disabled={busy}
                >
                  {localize("recordingIndex.cancel")}
                </button>
                <button
                  type="button"
                  disabled={
                    !erasing || busy || locked || formats.includes(erasing)
                  }
                  onClick={() => update({ eraseLocal: erasing })}
                >
                  {localize("sceneAlbum.delete")}
                </button>
              </div>
            )}
            {deleted && (
              <small role="status">
                .{deleted} · {localize("formats.eraseDone")}
              </small>
            )}
            {!!candidates?.length && (
              <div>
                {candidates.map((c) => (
                  <small key={c.folder}>
                    {c.folder || localize("recordingIndex.projectFolder")} ·{" "}
                    {Object.entries(c.counts)
                      .map(([f, n]) => "." + f + " " + n.toLocaleString())
                      .join(" · ")}
                    {c.examples.length > 0 &&
                      " · " +
                        localize("recordingIndex.eG") +
                        c.examples.join(", ")}
                  </small>
                ))}
              </div>
            )}
          </div>
        )}
        {summary && (
          <small>
            {localize("recordingIndex.lastScan")} ·{" "}
            {new Date(summary.at).toLocaleString()} ·{" "}
            {summary.counts.checked.toLocaleString()}{" "}
            {summary.complete ? "" : localize("recordingIndex.incomplete")}
          </small>
        )}
        {!p.tracking && (
          <div className="indexTools">
            <button
              className="clearIndex"
              disabled={!report || busy || !!p.index?.ticket}
              onClick={() => update({ reset: true })}
            >
              {localize("recordingIndex.clearIndexOnly")}
            </button>
            <button
              disabled={busy || !!p.index?.ticket}
              onClick={async () => {
                if (!p.index) {
                  refresh();
                  return;
                }
                try {
                  await invoke("work_action", {
                    id: p.id,
                    kind: "rebuild_index",
                  });
                  refresh();
                } catch {
                  fail(true);
                }
              }}
            >
              {localize("recordingIndex.rebuildIndex")}
            </button>
          </div>
        )}
        {p.splitParent && !active && !locked && (
          <div>
            {!retire ? (
              <button onClick={() => confirmRetire(true)}>
                {localize("recordingIndex.unregisterSeparateProject")}
              </button>
            ) : (
              <>
                <p>
                  {localize("recordingIndex.filesAndPreviousRecordsAreKeptEnd")}
                </p>
                <label>
                  <input
                    type="checkbox"
                    checked={reinclude}
                    onChange={(e) => include(e.target.checked)}
                  />
                  {localize("recordingIndex.trackFutureChangesInSplitParent", {
                    splitParent: String(p.splitParent),
                  })}
                </label>
                <button
                  disabled={busy}
                  onClick={() => {
                    confirmRetire(false);
                    include(false);
                  }}
                >
                  {localize("recordingIndex.cancel")}
                </button>
                <button
                  disabled={busy}
                  onClick={async () => {
                    block(true);
                    try {
                      await invoke("retire_child", { ...args, reinclude });
                      refresh();
                    } catch {
                      fail(true);
                    } finally {
                      block(false);
                    }
                  }}
                >
                  {localize("recordingIndex.confirmRemoval")}
                </button>
              </>
            )}
          </div>
        )}
        {open && report && (
          <>
            <div className="indexFilters">
              <input
                type="date"
                aria-label={localize("recordingIndex.date")}
                value={day}
                onChange={(e) => {
                  date(e.target.value);
                  page([]);
                }}
              />
              <select
                aria-label={localize("recordingIndex.session")}
                value={sid}
                onChange={(e) => {
                  session(e.target.value);
                  page([]);
                }}
              >
                <option value="">
                  {localize("recordingIndex.allSessions")}
                </option>
                {[...(active ? [active] : []), ...(history.value ?? [])].map(
                  (s) => (
                    <option key={s.id} value={s.id}>
                      {s.title || new Date(s.parts[0]?.at).toLocaleString()}
                    </option>
                  ),
                )}
              </select>
              <select
                aria-label={localize("recordingIndex.changeType")}
                value={kind}
                onChange={(e) => {
                  filter(e.target.value);
                  page([]);
                }}
              >
                <option value="">
                  {localize("recordingIndex.allChanges")}
                </option>
                {Object.entries(labels).map(([k, v]) => (
                  <option key={k} value={k}>
                    {v}
                  </option>
                ))}
              </select>
            </div>
            <strong>
              {localize("recordingIndex.net")}{" "}
              {BigInt(report.net) > 0n ? "+" : ""}
              {report.net} B ·{" "}
              <span data-tone={BigInt(report.plus) ? "green" : undefined}>
                +{report.plus} B
              </span>{" "}
              /{" "}
              <span data-tone={BigInt(report.minus) ? "red" : undefined}>
                −{report.minus} B
              </span>
            </strong>
            <p>
              {Object.entries(labels)
                .map(([k, v]) => v + " " + (report.totals[k] ?? 0))
                .join(" · ")}
            </p>
            <small>
              {localize(
                "recordingIndex.sizeDifferenceBetweenSavesUnverifiedChangesAre",
              )}
            </small>
            {report.rows.slice(0, 50).map((r) => (
              <div className="changeLine" key={r.seq}>
                <small>
                  {new Date(r.at).toLocaleString()} · {labels[r.kind]}
                  {r.source === "rescan" && (
                    <> · {localize("recordingIndex.rescan")}</>
                  )}
                </small>
                <span>
                  {r.from && r.from + " → "}
                  {r.path}
                </span>
                {localFileText((r as { local?: LocalFileDetail }).local) && (
                  <small>
                    {localFileText((r as { local?: LocalFileDetail }).local)}
                  </small>
                )}
                <span>
                  {r.before ?? "—"} → {r.after ?? "—"} B ·{" "}
                  {r.delta == null ? (
                    localize("recordingIndex.unknown")
                  ) : (
                    <b
                      data-tone={
                        BigInt(r.delta) > 0n
                          ? "green"
                          : BigInt(r.delta) < 0n
                            ? "red"
                            : undefined
                      }
                    >
                      {(BigInt(r.delta) > 0n ? "+" : "") + r.delta + " B"}
                    </b>
                  )}
                </span>
              </div>
            ))}
            {!!pages.length && (
              <button onClick={() => page(pages.slice(0, -1))}>
                {localize("recordingIndex.previous")}
              </button>
            )}
            {report.rows.length > 50 && (
              <button onClick={() => page([...pages, report.rows[49].seq])}>
                {localize("recordingIndex.next")}
              </button>
            )}
          </>
        )}
      </details>
    </div>
  );
}

function ComparisonSettings({
  projectId,
  refresh,
}: {
  projectId: string;
  refresh: () => void;
}) {
  const [keep, setKeep] = useState<boolean>();
  const [busy, setBusy] = useState(false);
  const [confirm, ask] = useState(false);
  const [failed, fail] = useState(false);
  const [erased, done] = useState(false);
  async function act(action: "read" | "enable" | "disable" | "erase") {
    if (busy) return;
    setBusy(true);
    fail(false);
    ask(false);
    try {
      const result = await invoke<boolean>("comparison_policy", {
        projectId,
        action,
      });
      if (typeof result !== "boolean") throw Error();
      setKeep(result);
      done(action === "erase");
      if (action !== "read") refresh();
    } catch {
      fail(true);
    } finally {
      setBusy(false);
    }
  }
  return (
    <details
      onToggle={(e) => {
        ask(false);
        if (e.currentTarget.open) void act("read");
      }}
    >
      <summary>{localize("recordingIndex.detailedComparisons")}</summary>
      <label>
        <input
          type="checkbox"
          checked={keep ?? false}
          disabled={busy || keep === undefined}
          onChange={(e) => void act(e.target.checked ? "enable" : "disable")}
        />
        {localize("recordingIndex.keepImageChangeMaps")}
      </label>
      <small>{localize("recordingIndex.onlyOnThisDevicePSDKRA")}</small>
      {confirm ? (
        <div>
          <p>{localize("recordingIndex.deleteAllMapsForThisProject")}</p>
          <button disabled={busy} onClick={() => ask(false)}>
            {localize("recordingIndex.cancel")}
          </button>
          <button disabled={busy} onClick={() => void act("erase")}>
            {localize("recordingIndex.deleteAll")}
          </button>
        </div>
      ) : (
        <button disabled={busy || keep === undefined} onClick={() => ask(true)}>
          {localize("recordingIndex.deleteMaps")}
        </button>
      )}
      {erased && (
        <small role="status">{localize("recordingIndex.mapsDeleted")}</small>
      )}
      {failed && (
        <button onClick={() => void act("read")}>
          {localize("recordingIndex.retry2")}
        </button>
      )}
    </details>
  );
}
