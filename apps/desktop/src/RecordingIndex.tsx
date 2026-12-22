import { invoke } from "@tauri-apps/api/core";
import { useState, useEffect, useRef } from "react";
import type { Project, Session, Snapshot } from "./log";
import { tr } from "./i18n.js";
import "./recordingIndex.css";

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
    if (!selection || confirm?.kind === "start") return;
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
          await invoke("recording_item", {
            item: {
              request,
              kind,
              id: p.id,
              session: snapshot[p.id]?.id ?? null,
              revision: p.scopeRevision ?? 0,
              exclusions: (excluded[p.id] ?? "").split("\n").filter(Boolean),
              apps:
                kind === "resume"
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
  function begin(kind: Kind, list: Project[]) {
    if (kind === "stop" || (kind === "start" && startMode === "ask")) {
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
    start: tr("기록 시작", "Start recording"),
    pause: tr("일시정지", "Pause"),
    resume: tr("재개", "Resume"),
    stop: tr("종료", "End"),
  };
  const busy = !!running || disabled;
  const toggle = () => (selection ? close() : choose([]));
  const label = selection
    ? tr("선택 닫기", "Done")
    : tr("여러 폴더 선택", "Select projects");
  const tools = data.journal && data.projects.length > 0 && (
    <div className="selectTools">
      {selection ? (
        <small role="status">
          {selected.length} {tr("선택", "selected")}
        </small>
      ) : (
        all.length > 0 && (
          <small
            title={tr(
              "현재 세션의 기록 구간을 합친 시간",
              "Combined time of open sessions",
            )}
          >
            {count} {tr("기록 중", "live")} · {Math.floor(unionMs(all) / 60000)}
            {tr("분", " min")}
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
          {tr("색인 후 자동 시작", "Starting after indexing")} ·{" "}
          {selected.filter((p) => p.index?.ticket).length}
        </small>
      )}
      {confirm?.kind === "start" && (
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
      {confirm?.kind === "stop" ? (
        <div className="confirmList">
          <strong>{confirm.targets.map((p) => p.name).join(", ")}</strong>
          <button
            disabled={busy}
            onClick={() => run("stop", confirm.targets, confirm.sessions)}
          >
            {tr("위 세션 종료", "End these sessions")}
          </button>
          <button onClick={() => ask(undefined)}>{tr("취소", "Cancel")}</button>
        </div>
      ) : (
        <div className="batchActions">
          {(overlaps("start") || overlaps("resume")) && (
            <small role="status">
              {tr(
                "겹치는 상위·하위 폴더는 하나씩 기록하세요.",
                "Record overlapping folders one at a time.",
              )}
            </small>
          )}
          {apps &&
            !apps.available &&
            apps.mode !== "never" &&
            targets("start").length > 0 && (
              <small role="status">
                {tr("파일만 기록해요. ", "Only files will be recorded. ")}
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
                aria-label={tr(
                  "선택한 " + list.length + "개 " + names[k],
                  names[k] + " " + list.length + " projects",
                )}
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
        aria-label={tr("기록 대상으로 선택 ", "Select for recording ") + p.name}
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
      ? ["recordingSignal", tr("기록 중", "Recording")]
      : state === "failed"
        ? ["indexFailed", tr("색인 실패", "Indexing failed")]
        : p.index?.ticket
          ? ["spin", tr("색인 후 자동 시작", "Starting after indexing")]
          : state === "queued" || state === "indexing"
            ? [
                "spin",
                state === "queued"
                  ? tr("색인 대기 중", "Waiting to index")
                  : tr("색인 중", "Indexing"),
              ]
            : sessions[p.id]
              ? ["paused", tr("일시정지", "Paused")]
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
            {tr("확인 필요 · 다시 시도", "Needs attention · Retry")}
          </button>
        </small>
      )
    );
  }
  return { tools, footer, checkbox, status, signal, busy: !!running };
}
import { mergeReport, type Report, type Policy } from "./changeReport";
import type { LocalChoice, LocalFileDetail } from "./log";
import { localFileText } from "./workSummary";
// Formats that may get a local-only comparison, never on by default.
const LOCAL_FORMATS = ["txt", "md", "png", "svg"];
type Detailed = Report & { local?: LocalChoice };
export function OtherFiles({
  p,
  active,
  checked,
  refresh,
}: {
  p: Project;
  active?: Session;
  checked?: number;
  refresh: () => void;
}) {
  const latest = useRef<{ key: string; data: Report } | undefined>(undefined);
  const queue = useRef(Promise.resolve());
  const [visible, visibility] = useState(!document.hidden);
  useEffect(() => {
    const change = () => visibility(!document.hidden);
    document.addEventListener("visibilitychange", change);
    return () => document.removeEventListener("visibilitychange", change);
  }, []);
  const [retire, confirmRetire] = useState(false),
    [reinclude, include] = useState(false);
  const [report, set] = useState<Detailed>(),
    [showAll, setShowAll] = useState(false),
    [candidates, count] = useState<LocalChoice["candidates"]>(),
    [open, expand] = useState(false),
    [error, fail] = useState(false),
    [busy, block] = useState(false);
  const [day, date] = useState(""),
    [kind, filter] = useState(""),
    [sid, session] = useState(""),
    [pages, page] = useState<number[]>([]),
    [revision, reload] = useState(0);
  const [history, list] = useState<Session[]>([]);
  const labels: Record<string, string> = {
    added: tr("추가", "Added"),
    changed: tr("변경", "Changed"),
    deleted: tr("삭제", "Deleted"),
    moved: tr("이동", "Moved"),
    unknown: tr("확인 필요", "Unverified"),
  };
  const args = { id: p.id, revision: p.scopeRevision ?? 0 };
  // A failed check keeps its last inventory, but nothing is scanning.
  const scanning = p.inventory?.scanning && p.index?.state !== "failed";
  const progress = scanning
    ? p.inventory?.counts.checked
    : p.tracking
      ? undefined
      : checked;
  useEffect(() => {
    if (!open || !visible) return;
    let disposed = false;
    void invoke<Session[]>("work_history", { id: p.id })
      .then((h) => {
        if (!disposed && Array.isArray(h))
          list(h.filter((s) => s.project === p.id));
      })
      .catch(() => {});
    return () => {
      disposed = true;
    };
  }, [p.id, open, active?.id, visible]);
  useEffect(() => {
    if (!visible || busy) return;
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
    const load = () => {
      queue.current = queue.current.then(async () => {
        if (disposed || document.hidden) return;
        const base =
          latest.current?.key === key ? latest.current.data : undefined;
        const cursor = base?.through;
        const past = pages.length > 0;
        const start = new Date(day + "T00:00:00");
        try {
          const v = await invoke<Report>("index_report", {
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
          });
          if (!disposed && v?.policy) {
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
          if (!disposed) fail(true);
        }
        if (!disposed && !document.hidden && p.tracking && open && !past)
          timer = window.setTimeout(load, 3000);
      });
    };
    void load();
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [
    open,
    visible,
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
    if (!open || !tracking) {
      setShowAll(false);
      count(undefined);
      return;
    }
    let disposed = false;
    void invoke<Detailed>("index_report", {
      ...args,
      query: { summaryOnly: true, localCandidates: true },
    })
      .then((v) => {
        if (!disposed) count(v?.local?.candidates);
      })
      .catch(() => {});
    return () => {
      disposed = true;
    };
  }, [p.id, p.scopeRevision, open, tracking, revision]);
  const update = async (query: {
    reset?: boolean;
    policy?: Policy;
    local?: { formats: string[] };
  }) => {
    block(true);
    try {
      await queue.current;
      const v = await invoke<Report>("index_report", {
        ...args,
        query: { ...query, summaryOnly: true },
      });
      latest.current = undefined;
      page([]);
      set(v);
      reload((n) => n + 1);
      if (!query.reset) refresh();
    } catch {
      fail(true);
    } finally {
      block(false);
    }
  };
  const policy = report?.policy ?? { enabled: false, skip: true };
  const formats = report?.local?.formats ?? [];
  const choices = LOCAL_FORMATS.map((format) => ({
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
  const title = tr("다른 파일의 변경도 기록", "Track changes to other files");
  return (
    <div className="otherFiles">
      <ComparisonSettings key={p.id} projectId={p.id} refresh={refresh} />
      {!p.tracking && progress != null && summary && (
        <small>
          {tr("이전 색인", "Previous index")} ·{" "}
          {summary.counts.checked.toLocaleString()} ·{" "}
          {new Date(summary.at).toLocaleString()}
        </small>
      )}
      {progress != null && (
        <small role="status">
          {p.tracking
            ? tr(
                "기록 중 · 기존 파일 확인 중",
                "Recording · Checking existing files",
              )
            : tr("파일 확인 중", "Checking files")}{" "}
          · {progress.toLocaleString()}
        </small>
      )}
      <div className="byteChoice">
        <strong>{title}</strong>
        {report ? (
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
          !error && <span>{tr("확인 중", "Loading")}</span>
        )}
      </div>
      <small>
        {tr(
          "녹음 파일(.wav)이나 상세 분석을 건너뛴 파일도 추가·삭제·수정과 크기 변화를 기록해요. 원본은 저장하지 않아요.",
          "Track additions, deletions, edits and size changes for files such as .wav recordings and files skipped during analysis. Originals aren’t stored.",
        )}
      </small>
      {report && !policy.enabled && (
        <small>
          {tr(
            "현재는 상세 분석이 가능한 파일만 기록해요.",
            "Only supported files are being analyzed.",
          )}
        </small>
      )}
      {policy.enabled && unavailable > 0 && (
        <small role="status">
          {tr(
            `바이트 변경을 추적하지 못한 파일 ${unavailable.toLocaleString()}개가 있어요. 잠긴 파일이나 하드 링크일 수 있어요. 나머지 파일은 계속 확인해요.`,
            `Couldn’t track byte changes in ${unavailable.toLocaleString()} ${unavailable === 1 ? "file" : "files"}. Check for locks or hard links. Checking continues for the remaining files.`,
          )}
        </small>
      )}
      {policy.enabled && skipped > 0 && tracked !== undefined && (
        <small>
          {p.tracking
            ? tr(
                `상세 분석을 건너뛴 ${skipped}개 중 ${tracked}개 추적 중`,
                `Tracking ${tracked} of ${skipped} files skipped during analysis`,
              )
            : tr(
                `상세 분석을 건너뛴 ${skipped}개 중 ${tracked}개 추적 예정`,
                `Will track ${tracked} of ${skipped} skipped files`,
              )}
        </small>
      )}
      {locked && (
        <small>
          {tr(
            "기록을 멈추거나 시작 예약을 취소하면 변경할 수 있어요.",
            "Pause recording or cancel the pending start to change this setting.",
          )}
        </small>
      )}
      {error && (
        <div role="alert">
          {tr("설정을 확인하지 못했어요.", "Couldn’t verify settings.")}{" "}
          <button onClick={() => reload((n) => n + 1)}>
            {tr("다시 시도", "Retry")}
          </button>
        </div>
      )}
      <details onToggle={(e) => expand(e.currentTarget.open)}>
        <summary>
          {tr("변경 내역과 제외 폴더", "Changes and excluded folders")}
        </summary>
        {policy.enabled && (
          <label>
            <input
              type="checkbox"
              disabled={busy || !!p.index?.ticket || p.tracking}
              checked={policy.skip}
              onChange={() =>
                update({ policy: { ...policy, skip: !policy.skip } })
              }
            />
            {tr("기타 파일에서 제외", "Skip in other files")} · .git,
            node_modules, .cache, __pycache__{" "}
            {summary && "(" + summary.suggested + " · " + summary.bytes + " B)"}
          </label>
        )}
        {policy.enabled && report?.local && (
          <div
            className="localFormats"
            role="group"
            aria-label={tr(
              "이 기기에서만 자세히 비교",
              "Closer comparison on this device",
            )}
          >
            <strong>
              {tr(
                "이 기기에서만 자세히 비교",
                "Closer comparison on this device",
              )}
            </strong>
            <small>
              {tr(
                "선택한 형식은 문단·구역·요소 단위 변화까지 비교해요. 결과는 이 기기의 색인에만 남고 기록 파일·내보내기·게시물에는 들어가지 않아요.",
                "Selected formats are compared by paragraph, region or element. Results stay in this device’s index and never enter record files, exports or posts.",
              )}
            </small>
            {(showAll ? choices : suggested).map(({ format: f, found }) => {
              return (
                <label key={f}>
                  <input
                    type="checkbox"
                    disabled={busy || locked}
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
            {suggested.length < choices.length && (
              <button
                type="button"
                aria-expanded={showAll}
                onClick={() => setShowAll((v) => !v)}
              >
                {showAll
                  ? tr("접기", "Show less")
                  : tr("전체 보기", "Show all")}
              </button>
            )}
            {!!candidates?.length && (
              <div>
                {candidates.map((c) => (
                  <small key={c.folder}>
                    {c.folder || tr("프로젝트 폴더", "Project folder")} ·{" "}
                    {Object.entries(c.counts)
                      .map(([f, n]) => "." + f + " " + n.toLocaleString())
                      .join(" · ")}
                    {c.examples.length > 0 &&
                      " · " + tr("예: ", "e.g. ") + c.examples.join(", ")}
                  </small>
                ))}
              </div>
            )}
          </div>
        )}
        {summary && (
          <small>
            {tr("최근 검사", "Last scan")} ·{" "}
            {new Date(summary.at).toLocaleString()} ·{" "}
            {summary.counts.checked.toLocaleString()}{" "}
            {summary.complete ? "" : tr("미완료", "Incomplete")}
          </small>
        )}
        {!p.tracking && (
          <div className="indexTools">
            <button
              className="clearIndex"
              disabled={!report || busy || !!p.index?.ticket}
              onClick={() => update({ reset: true })}
            >
              {tr("색인만 삭제", "Clear index only")}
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
              {tr("색인 다시 만들기", "Rebuild index")}
            </button>
          </div>
        )}
        {p.splitParent && !active && !locked && (
          <div>
            {!retire ? (
              <button onClick={() => confirmRetire(true)}>
                {tr("독립 프로젝트 등록 해제", "Unregister separate project")}
              </button>
            ) : (
              <>
                <p>
                  {tr(
                    "이전 기록과 실제 파일은 유지합니다. 두 프로젝트의 세션을 먼저 종료해 주세요.",
                    "Files and previous records are kept. End both sessions first.",
                  )}
                </p>
                <label>
                  <input
                    type="checkbox"
                    checked={reinclude}
                    onChange={(e) => include(e.target.checked)}
                  />
                  {tr(
                    `앞으로 ‘${p.splitParent}’에서 다시 기록`,
                    `Track future changes in ${p.splitParent}`,
                  )}
                </label>
                <button
                  disabled={busy}
                  onClick={() => {
                    confirmRetire(false);
                    include(false);
                  }}
                >
                  {tr("취소", "Cancel")}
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
                  {tr("등록 해제 확인", "Confirm removal")}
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
                aria-label={tr("날짜", "Date")}
                value={day}
                onChange={(e) => {
                  date(e.target.value);
                  page([]);
                }}
              />
              <select
                aria-label={tr("세션", "Session")}
                value={sid}
                onChange={(e) => {
                  session(e.target.value);
                  page([]);
                }}
              >
                <option value="">{tr("전체 세션", "All sessions")}</option>
                {[...(active ? [active] : []), ...history].map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.title || new Date(s.parts[0]?.at).toLocaleString()}
                  </option>
                ))}
              </select>
              <select
                aria-label={tr("변경 종류", "Change type")}
                value={kind}
                onChange={(e) => {
                  filter(e.target.value);
                  page([]);
                }}
              >
                <option value="">{tr("모든 변경", "All changes")}</option>
                {Object.entries(labels).map(([k, v]) => (
                  <option key={k} value={k}>
                    {v}
                  </option>
                ))}
              </select>
            </div>
            <strong>
              {tr("순증감", "Net")} {BigInt(report.net) > 0n ? "+" : ""}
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
              {tr(
                "저장 전후 크기 차이입니다. 미확정 변화는 합산하지 않습니다.",
                "Size difference between saves. Unverified changes are excluded.",
              )}
            </small>
            {report.rows.slice(0, 50).map((r) => (
              <div className="changeLine" key={r.seq}>
                <small>
                  {new Date(r.at).toLocaleString()} · {labels[r.kind]}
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
                    tr("미확인", "Unknown")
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
                {tr("이전", "Previous")}
              </button>
            )}
            {report.rows.length > 50 && (
              <button onClick={() => page([...pages, report.rows[49].seq])}>
                {tr("다음", "Next")}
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
      <summary>{tr("자세히 비교", "Detailed comparisons")}</summary>
      <label>
        <input
          type="checkbox"
          checked={keep ?? false}
          disabled={busy || keep === undefined}
          onChange={(e) => void act(e.target.checked ? "enable" : "disable")}
        />
        {tr("그림 변경 위치 보관", "Keep image change maps")}
      </label>
      <small>
        {tr("이 기기에만 · PSD, KRA", "Only on this device · PSD, KRA")}
      </small>
      {confirm ? (
        <div>
          <p>
            {tr(
              "이 프로젝트의 지도만 모두 지울까요?",
              "Delete all maps for this project?",
            )}
          </p>
          <button disabled={busy} onClick={() => ask(false)}>
            {tr("취소", "Cancel")}
          </button>
          <button disabled={busy} onClick={() => void act("erase")}>
            {tr("모두 삭제", "Delete all")}
          </button>
        </div>
      ) : (
        <button disabled={busy || keep === undefined} onClick={() => ask(true)}>
          {tr("지도 삭제", "Delete maps")}
        </button>
      )}
      {erased && (
        <small role="status">{tr("지도를 삭제했어요", "Maps deleted")}</small>
      )}
      {failed && (
        <button onClick={() => void act("read")}>
          {tr("다시 확인", "Retry")}
        </button>
      )}
    </details>
  );
}
