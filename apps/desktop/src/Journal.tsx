import { tr, displayDate, quantity, locale, language } from "./i18n.js";
import { useLayoutEffect } from "react";
import type { Panel } from "./ProjectPanel";
import { useEffect, useState, useMemo, useRef, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useUnsavedEdit } from "./dirty";
import { Icon } from "./Icons";
import { Help, AppTile } from "./RunningApps";
import { Breakdown, seconds, type Preview, LiveTable } from "./SessionApps";
import {
  liveVersion,
  analysisLimit,
  metricSeries,
  currentPath,
  connected,
  inLocation,
  summary,
  type Row,
  type Project,
  type Live,
} from "./log";
import { rowTime } from "./workSummary";
import { importResult } from "./Import";
import { WorkTimeline } from "./WorkTimeline";
import {
  indexFailureHint,
  moreUnreadable,
  unreadableNotice,
} from "./errorText";
import type { Choice, Counts } from "./log";

import type { Part, Session, Journal } from "./log";
import {
  useJournalParts,
  useText,
  type DetailParts,
  type DetailPlace,
} from "./slots";
export type { Journal } from "./log";
type Action = (name: string, args?: Record<string, unknown>) => void;
// Must match hhh_core::registry::supported_formats.
export const FORMATS =
  "AI, BLEND, CLIP, DOCX, DWG, HWPX, KRA, PPTX, PRPROJ, PSD, RPP, TSCN, XLSX";
export const began = (s: Session) => s.parts[0].at;
const end = (s: Session) => s.parts.at(-1)!.to;
export const stamp = (t: number) =>
  new Date(t).toLocaleTimeString(locale(), {
    hourCycle: "h23",
    hour: "2-digit",
    minute: "2-digit",
  });
export function date(t: number) {
  const d = new Date(t);
  return [
    d.getFullYear(),
    String(d.getMonth() + 1).padStart(2, "0"),
    String(d.getDate()).padStart(2, "0"),
  ].join("-");
}
export function day(t: number) {
  const d = new Date();
  if (date(t) === date(+d)) return tr("오늘", "Today");
  d.setDate(d.getDate() - 1);
  return date(t) === date(+d)
    ? tr("어제", "Yesterday")
    : language() === "ko"
      ? date(t)
      : new Date(t).toLocaleDateString(locale());
}
export const duration = (s: Session, work = true) =>
  s.parts.reduce(
    (v, p) =>
      v +
      ((work ? p.kind === "running" : p.kind === "manual" || p.kind === "auto")
        ? Math.max(0, p.to - p.at)
        : 0),
    0,
  );
function timer(ms: number) {
  return [
    Math.floor(ms / 3600000),
    Math.floor(ms / 60000) % 60,
    Math.floor(ms / 1000) % 60,
  ]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
}
export const elapsed = (s: Session) => timer(duration(s));
const labels = () => ({
  running: tr("기록 중", "Recording"),
  manual: tr("일시정지", "Paused"),
  auto: tr("자동 일시정지", "Auto-pause"),
  gap: tr("확인 불가", "Unknown"),
  ended: tr("기록 완료", "Completed"),
  recovered: tr("중단된 기록", "Interrupted"),
});
function Strip({ s }: { s: Session }) {
  return (
    <div
      className="ribbon"
      aria-label={tr("작업과 휴식 구간", "Work and break periods")}
    >
      {s.parts.map((v, i) => (
        <i
          key={i}
          data-kind={v.kind}
          style={{ flexGrow: Math.max(1, v.to - v.at) }}
          title={labels()[v.kind] + " · " + stamp(v.at) + " – " + stamp(v.to)}
        />
      ))}
    </div>
  );
}
export function SessionControl({
  peerBusy,
  p,
  j,
  counts,
  act,
  busy,
  stale,
  children,
  refresh,
  settings,
  scope,
  scenes,
  panel,
  apps,
  resumeApps,
  appsAfterIndex,
}: {
  peerBusy?: boolean;
  p: Project;
  j: Journal;
  counts?: Counts | null;
  act: Action;
  busy: boolean;
  stale: boolean;
  children: ReactNode;
  refresh: () => void;
  settings: () => void;
  scope: string;
  scenes?: boolean | null;
  panel: Panel;
  apps: boolean;
  /** The app answer for Resume, from resumeChoice. */
  resumeApps?: Choice;
  /** A start would record apps, which waits for the index. */
  appsAfterIndex?: boolean;
}) {
  const s = j.active[p.id];
  const skipped = p.inventory?.skipped ?? 0;
  const unreadable = p.inventory?.unreadable ?? 0;
  const unreadablePaths = (p.inventory?.unreadablePaths ?? []).slice(0, 3);
  const waiting = p.index?.ticket;
  if (waiting)
    return (
      <section className="nowCard indexWait" aria-live="polite">
        <h2>{tr("프로젝트 색인 중", "Indexing project")}</h2>
        <p>
          {tr(
            "색인이 끝나면 자동으로 기록을 시작해요. 그때부터 저장한 변경 사항을 기록합니다.",
            "Recording will start automatically when indexing finishes. Saves will count from then on.",
          )}
        </p>
        <progress aria-label={tr("색인 진행 상황", "Indexing progress")} />
        <small>
          {p.inventory
            ? tr("확인한 파일 ", "Files checked ") +
              (p.inventory.counts.checked ?? 0).toLocaleString() +
              (p.index?.remaining
                ? tr(" · 비교 준비 중 ", " · Preparing ") + p.index.remaining
                : "")
            : tr("색인 대기 중", "Waiting to index")}
        </small>
        <button
          className="border"
          disabled={busy}
          onClick={() =>
            act("work_action", {
              id: p.id,
              kind: "cancel_index",
              session: waiting,
            })
          }
        >
          {tr("시작 대기 취소", "Cancel pending start")}
        </button>
      </section>
    );
  const recent = s?.rows
    .slice(-2)
    .reverse()
    .map((id) => p.rows.find((r) => r.id === id));
  return (
    <>
      <section
        className="nowCard"
        data-phase={
          stale ? "checking" : (s?.state ?? p.index?.state ?? "ready")
        }
      >
        <div className="spread">
          <div className="helpLine">
            <h2 aria-live="polite">
              {stale ? (
                tr("연결 확인 중", "Connecting")
              ) : s ? (
                <>
                  <i className={p.tracking ? "dot live" : "dot rest"} />
                  {labels()[s.state]}
                </>
              ) : p.index?.state === "failed" ? (
                tr("폴더 확인 실패", "Folder check failed")
              ) : p.index &&
                (p.index.state === "queued" || p.index.state === "indexing") ? (
                tr("프로젝트 색인 중", "Indexing project")
              ) : (
                tr("기록 준비", "Ready to record")
              )}
            </h2>
            <Help
              label={tr("기록 범위와 지원 형식", "Scope and supported formats")}
            >
              {tr(
                "선택한 프로젝트와 하위 폴더 전체에서 저장을 확인해요. 제외한 경로는 건너뛰어요.",
                "Records saves in this project and its subfolders, skipping excluded paths.",
              )}
              <p>{tr("지원 형식 · " + FORMATS, "Formats · " + FORMATS)}</p>
              {!!counts?.formats.length && (
                <p>
                  {tr("이 폴더 ·", "This folder ·")} {counts.formats.join(", ")}
                </p>
              )}
            </Help>
          </div>
          {!s ? (
            <small role={p.index?.state === "failed" ? "alert" : undefined}>
              {p.index?.state === "failed" ? (
                indexFailureHint(p.error)
              ) : counts === null ? (
                <button onClick={refresh}>
                  {tr(
                    "폴더 확인 실패 · 다시 확인",
                    "Folder check failed · Retry",
                  )}
                </button>
              ) : counts === undefined ? (
                tr("파일 확인 중…", "Checking files…")
              ) : (
                <>
                  <Icon name="doc" /> {tr("지원 파일", "Supported files")}{" "}
                  {counts.candidates.toLocaleString(locale())}
                  {tr("개", "")}
                </>
              )}
            </small>
          ) : (
            <small>
              {stamp(began(s))} {tr("시작 ·", "·")}{" "}
              {s.apps
                ? tr("파일과 앱", "Files and apps")
                : tr("파일만", "Files only")}
              {tr(" 기록", "")}
            </small>
          )}
        </div>
        {!s && appsAfterIndex && p.index?.state === "failed" && (
          <small className="indexNotice" role="status">
            {tr(
              "색인이 끝나야 앱 기록이 시작돼요.",
              "App recording starts once indexing finishes.",
            )}
          </small>
        )}
        {skipped > 0 && (
          <small className="indexNotice" role="status">
            {tr(
              `파일 ${skipped.toLocaleString(locale())}개를 분석하지 못했어요. 다시 저장하면 자동으로 확인해요.`,
              `Skipped ${skipped.toLocaleString(locale())} ${skipped === 1 ? "file" : "files"} during analysis. Saving again triggers a new check.`,
            )}
          </small>
        )}
        {unreadable > 0 && (
          <div className="indexNotice unreadableNotice" role="status">
            {unreadableNotice(unreadable, p.index?.state === "failed")}
            {unreadablePaths.length > 0 && (
              <ul aria-label={tr("열지 못한 파일", "Files not opened")}>
                {unreadablePaths.map((path) => (
                  <li key={path}>{path}</li>
                ))}
                {unreadable > unreadablePaths.length && (
                  <li>{moreUnreadable(unreadable, unreadablePaths.length)}</li>
                )}
              </ul>
            )}
          </div>
        )}
        <div className="spread">
          <div className="actions">
            {s ? (
              <>
                <strong
                  className="readout"
                  aria-label={tr("작업 시간", "Work time")}
                >
                  {timer(duration(s))}
                </strong>
                <small>
                  {tr("휴식", "Break")} {seconds(duration(s, false))}{" "}
                  {tr("· 저장", "· Saves")} {s.rows.length}
                  {tr("건", "")}
                </small>
              </>
            ) : (
              <div className="recordScope">
                <strong>
                  <Icon name="folder" />
                  {tr("프로젝트 폴더", "Project folder")}
                </strong>
                <span>
                  {tr("앱 활동 · ", "App activity · ")}
                  {scope}
                </span>
                {scenes !== undefined && (
                  <span>
                    {tr("중간 이미지 · ", "Progress images · ") +
                      (scenes === null
                        ? tr("확인 중", "Checking")
                        : scenes
                          ? tr("보관 중", "Enabled")
                          : tr("꺼짐", "Off"))}
                  </span>
                )}
              </div>
            )}
          </div>
          <div className="actions">
            {s ? (
              <>
                <button
                  className="solid"
                  disabled={busy || ((peerBusy || stale) && !p.tracking)}
                  onClick={() =>
                    act(p.tracking ? "pause_tracking" : "work_action", {
                      id: p.id,
                      kind: "resume",
                      session: s.id,
                      ...(!p.tracking && resumeApps && { apps: resumeApps }),
                    })
                  }
                >
                  <Icon name={p.tracking ? "pause" : "play"} />
                  {p.tracking ? tr("일시정지", "Pause") : tr("재개", "Resume")}
                </button>
                <button
                  className="border finish"
                  disabled={busy}
                  onClick={() =>
                    act("work_action", {
                      id: p.id,
                      kind: "stop",
                      session: s.id,
                    })
                  }
                >
                  <Icon name="stop" />
                  {tr("기록 중지", "Stop recording")}
                </button>
              </>
            ) : (
              children
            )}
          </div>
        </div>
        {s && <Strip s={s} />}
        {s?.state === "auto" && (
          <small>
            {j.settings.enabled && j.settings.resume
              ? tr(
                  "활동이 감지되면 이어서 기록해요.",
                  "Recording resumes when activity is detected.",
                )
              : tr(
                  "재개를 누르면 이어서 기록해요.",
                  "Press Resume to keep recording.",
                )}
          </small>
        )}
        {apps && (
          <button
            disabled={busy}
            className="appOnly"
            onClick={() => act("stop_session_apps", { projectId: p.id })}
          >
            <Icon name="tile" />
            {tr("앱 기록만 중단", "Stop app recording")}
          </button>
        )}
        {!s && p.index?.state !== "failed" && counts?.candidates === 0 && (
          <small>
            {tr(
              "지원하는 파일을 저장하면 여기에 표시돼요.",
              "Supported files appear here when saved.",
            )}
          </small>
        )}
      </section>
      {!s ? (
        <div className="scopeLinks">
          <button onClick={settings}>
            <Icon name="settings" />
            {tr("기록 범위 설정", "Recording settings")}
          </button>
          {scenes !== undefined && (
            <button onClick={() => panel.move({ screen: "scenes" })}>
              {tr("중간 이미지 보관 설정", "Progress image settings")}
            </button>
          )}
        </div>
      ) : (
        <div className="journal recent">
          <h3>{tr("최근 저장", "Recent saves")}</h3>
          {!!p.pending && (
            <small>{tr("파일 분석 중…", "Analyzing files…")}</small>
          )}
          {recent?.map(
            (r) =>
              r && (
                <FileLine
                  key={r.id}
                  r={r}
                  onClick={() => panel.move({ screen: "file", file: r.id })}
                />
              ),
          )}
          {!recent?.length && !p.pending && (
            <small>
              {tr(
                "파일을 저장하면 여기에 표시돼요.",
                "Files will appear here when you save.",
              )}
            </small>
          )}
        </div>
      )}
    </>
  );
}
const historical = (r: Row) =>
  r.record.observation.source === "historical_import";
const filename = (r: Row) => currentPath(r).split("/").at(-1)!;
const ext = (r: Row) =>
  r.record.observation.format?.toUpperCase() || tr("기타", "Other");
function netChange(row: Row) {
  const c = row.record.observation.changes;
  if (!c) return;
  return (
    [
      [c.layers_net_change, tr("레이어 순변화", "Net layers")],
      [c.worksheets_net_change, tr("워크시트 순변화", "Net worksheets")],
      [c.slides_net_change, tr("슬라이드 순변화", "Net slides")],
      [c.nodes_net_change, tr("노드 순변화", "Net nodes")],
    ] as const
  ).find(([value]) => value != null && value !== 0);
}

function Chips({ r, inList = false }: { r: Row; inList?: boolean }) {
  const o = r.record.observation,
    c = o.changes,
    add = c?.characters_added,
    del = c?.characters_removed;
  const safe = !r.correction && !analysisLimit(o.limits);
  const net = safe && o.state === "changed" ? netChange(r) : undefined;
  return (
    <div className="chips">
      {safe &&
        o.state === "baseline" &&
        !summary(r).startsWith(tr("첫 저장본", "First save")) && (
          <span data-tone="gray">
            <Icon name="save" />
            {tr("첫 저장본", "First save")}
          </span>
        )}
      {safe && o.state === "changed" && (add || del) ? (
        <>
          {!!add && (
            <span data-tone="green">
              +{quantity(add, "자 추가", "character added", "characters added")}
            </span>
          )}
          {!!del && (
            <span data-tone="red">
              −
              {quantity(
                del,
                "자 삭제",
                "character deleted",
                "characters deleted",
              )}
            </span>
          )}
        </>
      ) : net && net[0] != null ? (
        <>
          {net[1]}{" "}
          <span data-tone={net[0] > 0 ? "green" : "red"}>
            {net[0] > 0 ? "+" : "−"}
            {Math.abs(net[0]).toLocaleString(locale())}
            {tr("개", "")}
          </span>
          {c?.mask_changed != null && (
            <span>
              {c.mask_changed
                ? tr("마스크 변경", "Mask changed")
                : tr("마스크 동일", "Mask unchanged")}
            </span>
          )}
        </>
      ) : (
        <span data-tone="gray">
          <Icon name={o.state === "changed" ? "pencil" : "doc"} />
          {summary(r)}
        </span>
      )}
      {currentPath(r) !== r.relative && <span>{tr("이동", "Moved")}</span>}
      {!inList && historical(r) && <span>{tr("가져옴", "Imported")}</span>}
    </div>
  );
}
// A timestamp with a zone denotes an instant. Imported dates without
// a time or zone must keep their original calendar day.
function localSaveTime(row: Row) {
  const raw = rowTime(row.record);
  if (!raw || !/T.*(Z|[+-]\d\d:\d\d)$/.test(raw)) return raw;
  const at = Date.parse(raw.replace(/\.(\d{3})\d+/, ".$1"));
  return Number.isFinite(at)
    ? date(at) +
        "T" +
        stamp(at) +
        ":" +
        String(new Date(at).getSeconds()).padStart(2, "0")
    : raw;
}
function FileLine({
  fromTimeline = false,
  r,
  onClick,
  count,
}: {
  fromTimeline?: boolean;
  r: Row;
  onClick: () => void;
  count?: number;
}) {
  const raw = localSaveTime(r);
  const when =
    displayDate(raw?.slice(0, 16).replace("T", " · ")) ??
    r.record.observation.date ??
    tr("날짜 미상", "Unknown date");
  return (
    <button
      data-return-key={(fromTimeline ? "event-" : "file-") + r.id}
      className="entry"
      onClick={(e) => {
        e.currentTarget.focus({ preventScroll: true });
        onClick();
      }}
    >
      <span
        className="format"
        data-kind={
          /PSD|KRA|AI/.test(ext(r))
            ? "art"
            : ext(r) === "XLSX"
              ? "sheet"
              : "doc"
        }
      >
        <Icon name="doc" />
        {ext(r)}
      </span>
      <span className="fileInfo">
        <b title={currentPath(r)}>{filename(r)}</b>
        <small>
          {when}
          {historical(r) && tr(" · 가져옴", " · Imported")}
          {count != null && tr(" · 저장 ", " · Saves ") + count + tr("건", "")}
        </small>
      </span>
      <Chips r={r} inList />
      <Icon name="arrow" />
    </button>
  );
}
function seriesFor(rows: Row[]) {
  const keys = [
    "characters",
    "layers",
    "slides",
    "nodes",
    "worksheets",
  ] as const;
  const index = keys.findIndex((k) =>
    rows.some((r) => r.record.observation.metrics?.[k] != null),
  );
  if (index < 0) return;
  const values = metricSeries(rows, keys[index]);
  return { index, values: new Map(rows.map((r, i) => [r.id, values[i]])) };
}

function versionStamp(r: Row) {
  return (
    displayDate(localSaveTime(r)?.replace("T", " ").slice(0, 19)) ??
    r.record.observation.date ??
    tr("날짜 미상", "Unknown date")
  );
}

function Chart({
  rows,
  series,
  selected,
  preview,
  choose,
}: {
  rows: Row[];
  series: NonNullable<ReturnType<typeof seriesFor>>;
  selected: number;
  preview: (id?: number) => void;
  choose: (id: number) => void;
}) {
  const title = [
    tr("본문 글자 수", "Characters"),
    tr("레이어 수", "Layers"),
    tr("슬라이드 수", "Slides"),
    tr("노드 수", "Nodes"),
    tr("워크시트 수", "Worksheets"),
  ][series.index];
  const visible = rows.slice(-24);
  const peak = Math.max(0, ...visible.map((r) => series.values.get(r.id) ?? 0));
  return (
    <div className="plot">
      <header className="spread">
        <b>{title}</b>
        <small>
          {tr("최근", "Latest")} {quantity(visible.length, "개 저장본", "save")}{" "}
          {tr("· 최대", "· Peak")} {peak.toLocaleString(locale())}
        </small>
      </header>
      <div
        className="columns"
        role="group"
        aria-label={title}
        onMouseLeave={() => preview()}
      >
        {visible.map((r) => {
          const value = series.values.get(r.id);
          const label = value?.toLocaleString(locale()) ?? "–";
          const time = versionStamp(r);
          const description =
            time +
            " · " +
            title +
            " " +
            (value == null ? tr("미확인", "Unknown") : label);
          return (
            <button
              key={r.id}
              title={description}
              aria-label={description}
              aria-pressed={selected === r.id}
              onMouseMove={() => preview(r.id)}
              onClick={() => {
                preview(undefined);
                choose(r.id);
              }}
            >
              <i
                style={{ height: value ? Math.max(2, (value / peak) * 96) : 0 }}
              >
                {visible.length <= 6 && <b>{label}</b>}
              </i>
              {visible.length <= 6 && (
                <small>{time.match(/\d{2}:\d{2}:\d{2}/)?.[0] ?? time}</small>
              )}
            </button>
          );
        })}
      </div>
    </div>
  );
}

function comparison(r: Row, series: ReturnType<typeof seriesFor>) {
  if (!series) return null;
  const { observation: o } = r.record;
  const current = series.values.get(r.id);
  if (current == null || o.state === "baseline") return null;
  const previous =
    r.previous != null &&
    !r.correction &&
    !analysisLimit(o.limits) &&
    o.state === "changed"
      ? series.values.get(r.previous)
      : undefined;
  const unit = [
    tr("자", " chars"),
    tr("개", " layers"),
    tr("장", " slides"),
    tr("개", " nodes"),
    tr("개", " worksheets"),
  ][series.index];
  return (
    <small>
      {previous != null && previous.toLocaleString(locale()) + unit + " → "}
      {current.toLocaleString(locale()) + unit}
    </small>
  );
}

function AppDetail({ id, project }: { id: string; project: string }) {
  const [view, set] = useState<Preview | null>();
  useEffect(() => {
    let alive = true;
    invoke<Preview>("preview_session_apps", {
      project,
      sessionId: id,
    }).then(
      (v) => alive && set(v),
      () => alive && set(null),
    );
    return () => {
      alive = false;
    };
  }, [id, project]);
  return view ? (
    <Breakdown
      view={view}
      item={{
        id,
        links: {},
        startedAt: view.startedAt,
        end: view.payload.observedUntilMs,
      }}
    />
  ) : (
    <p>
      {view === null
        ? tr(
            "삭제되었거나 확인할 수 없는 앱 기록이에요.",
            "App record deleted or unavailable.",
          )
        : tr("앱 기록을 불러오는 중…", "Loading app records…")}
    </p>
  );
}
type Target = { session: string } | { file: number };
export function Detail({
  parts,
  panel,
  pending,
  s,
  row,
  rows,
  byRow,
  go,
  back,
  act,
  live,
  stale,
}: {
  parts?: (place: DetailPlace) => DetailParts;
  panel: Panel;
  pending: number;
  s?: Session;
  row?: Row;
  rows: Row[];
  byRow: Map<number, Session>;
  go: (target: Target) => void;
  back: () => void;
  act: Action;
  live?: Live;
  stale: boolean;
}) {
  const previousSave =
    s?.media && panel.returnKey?.match(/^timeline-(save|all)-(\d+)$/);
  const returnSave = previousSave
    ? {
        row: Number(previousSave[2]),
        filter:
          previousSave[1] === "save" ? ("save" as const) : ("all" as const),
      }
    : undefined;
  const [tab, pick] = useState(
      !(panel.view.screen === "result" && panel.view.timelapse) &&
        returnSave == null &&
        !panel.returnKey?.startsWith("event-") &&
        s &&
        (pending || s.rows.length)
        ? 1
        : 0,
    ),
    [limit, more] = useState(30),
    [editing, edit] = useState(false);
  const [title, rename] = useState(s?.title ?? "");
  useUnsavedEdit(editing && !!s && title !== s.title);
  const finished = panel.view.screen === "result" && panel.view.finished;
  useEffect(() => {
    if (s?.title === title) edit(false);
  }, [s?.title]);
  const versions = useMemo(() => {
    const ids = row ? connected(rows, row.id) : new Set(s?.rows);
    return rows.filter((r) => ids.has(r.id));
  }, [rows, row?.id, s?.rows]);
  const series = useMemo(
    () => (row ? seriesFor(versions) : undefined),
    [versions, row?.id],
  );
  const added =
    parts?.({
      panel,
      session: s,
      versions,
      finished: !!finished,
      stale,
    }) ?? {};
  const done = added.done ?? { label: tr("완료", "Done"), solid: true };
  const [chosen, choose] = useState<number>();
  const [hovered, preview] = useState<number>();
  const selected =
    hovered ??
    (chosen != null && series?.values.has(chosen) ? chosen : row?.id);
  const timeline = useMemo(() => {
    const list: { at: number; r?: Row; part?: Part }[] = versions.map((r) => ({
      at:
        Date.parse(
          (rowTime(r.record) ?? r.record.observation.date ?? "").replace(
            /\.(\d{3})\d+/,
            ".$1",
          ),
        ) || 0,
      r,
      part: undefined as Part | undefined,
    }));
    if (s && tab === 0 && !s.media)
      for (const part of s.parts) list.push({ at: part.at, part });
    return list.sort((a, b) => b.at - a.at);
  }, [versions, s, tab]);
  return (
    <section
      className="sheetDetail resultPage"
      data-session={s ? "" : undefined}
      aria-label={
        s ? tr("세션 상세", "Session details") : tr("파일 상세", "File details")
      }
    >
      <div className="spread">
        <div className="detailTitle">
          <h2>
            {row
              ? filename(row)
              : s?.title ||
                (finished
                  ? tr("이번 세션 결과", "This session")
                  : tr("세션 결과", "Session results"))}
          </h2>
          {row && (
            <small title={currentPath(row)}>
              {currentPath(row) !== filename(row) && currentPath(row) + " · "}
              {tr("저장", "Saves")} {versions.length}
              {tr("건", "")}
            </small>
          )}
        </div>
        <button
          className={finished && done.solid ? "solid" : "border"}
          onClick={back}
        >
          {finished
            ? done.label
            : panel.previous?.screen === "sessions"
              ? tr("탐색으로", "Back to Explore")
              : tr("돌아가기", "Back")}
        </button>
      </div>
      {row && (
        <>
          {series && (
            <Chart
              rows={versions}
              series={series}
              selected={selected ?? row.id}
              preview={preview}
              choose={(id) => {
                preview(undefined);
                choose(id);
                const position = timeline.findIndex(
                  (entry) => entry.r?.id === id,
                );
                if (position >= limit) more(position + 1);
              }}
            />
          )}
          {added.file}
        </>
      )}
      {s && (
        <>
          <div className="actions shareLine">
            {" "}
            <small>
              {new Date(began(s)).toLocaleDateString(locale())} ·{" "}
              {stamp(began(s))} – {stamp(end(s))} · {labels()[s.state]}
            </small>
            {!editing ? (
              <button onClick={() => edit(true)}>
                <Icon name="pencil" />
                {tr("이름 변경", "Rename")}
              </button>
            ) : (
              <form
                className="renameWork"
                onSubmit={(e) => {
                  e.preventDefault();
                  act("work_action", {
                    id: s.project,
                    session: s.id,
                    kind: "rename",
                    title,
                  });
                }}
              >
                <input
                  autoFocus
                  aria-label={tr("세션 이름", "Session name")}
                  maxLength={64}
                  placeholder={tr("세션 이름", "Session name")}
                  value={title}
                  onChange={(e) => rename(e.target.value)}
                />
                <button disabled={title === s.title} className="border">
                  {tr("이름 저장", "Save name")}
                </button>
                <button
                  type="button"
                  onClick={() => {
                    edit(false);
                    rename(s.title);
                  }}
                >
                  {tr("취소", "Cancel")}
                </button>
              </form>
            )}
            {added.actions}
          </div>
          <div className="summaryLine">
            <strong>
              <small>{tr("작업 시간", "Work time")}</small>
              {timer(duration(s))}
            </strong>
            {!!versions.length && (
              <span>
                {tr("파일 ", "")}
                {quantity(
                  new Set(versions.map(currentPath)).size,
                  "개",
                  "file",
                )}
              </span>
            )}
            <span>
              {tr("휴식", "Break")} {seconds(duration(s, false))}
            </span>
            <span>
              {pending
                ? tr("분석 중…", "Analyzing…")
                : tr("파일 저장 ", "File saves: ") +
                  s.rows.length +
                  tr("건", "")}
            </span>
          </div>
          {added.summary}
          {!s.media && s.parts.length > 1 && <Strip s={s} />}
          {added.strip}
          {finished && (
            <small role="status">
              {tr("이 기기에 저장됨", "Saved on this device")}
            </small>
          )}
          {!pending && !s.rows.length && (
            <div className="noSessionSaves">
              <p>
                {tr(
                  "작업 시간은 기록됐어요. 이번 세션에는 파일 저장이 없어요.",
                  "Your work time was recorded. No file saves were detected.",
                )}
              </p>
              <details>
                <summary>
                  {tr("파일 저장이 보이지 않나요?", "Missing a save?")}
                </summary>
                <p>
                  {tr(
                    "기록 중에 이 프로젝트의 지원 형식 파일(" +
                      FORMATS +
                      ")을 저장하면 저장 기록이 남아요.",
                    "Save a supported file (" +
                      FORMATS +
                      ") in this project while recording to see it here.",
                  )}
                </p>
              </details>
            </div>
          )}
          <div
            className="switches sessionViews"
            role="group"
            aria-label={tr("세션 보기", "Session view")}
          >
            {[
              s.media
                ? tr("작업 타임라인", "Work timeline")
                : tr("타임라인", "Timeline"),
              tr("파일", "Files"),
              tr("앱", "Apps"),
            ].map((v, i) => (
              <button key={i} aria-pressed={tab === i} onClick={() => pick(i)}>
                {v}
              </button>
            ))}
          </div>
        </>
      )}
      {s?.media && (
        <WorkTimeline
          panel={panel}
          key={s.id}
          open={tab === 0}
          returnSave={returnSave}
          change={(row) => <Chips r={row} inList />}
          s={s}
          rows={versions}
          go={(file) => go({ file })}
        />
      )}
      {s?.media && tab === 0 ? null : s && tab === 2 ? (
        <>
          {live && <LiveTable live={live} stale={stale} />}
          {!s.captures.length && !live && (
            <p>{tr("함께 기록된 앱이 없어요.", "No apps recorded.")}</p>
          )}
          {s.captures
            .filter((id) => id !== live?.id)
            .map((id, i) => (
              <section className="breakdown" key={id}>
                <h3>
                  {tr("앱 기록 · 구간", "App activity · Periods")} {i + 1}
                </h3>
                <AppDetail id={id} project={s.project} />
              </section>
            ))}
        </>
      ) : (
        <>
          {!timeline.length && !!pending && (
            <p>{tr("파일 분석 중…", "Analyzing files…")}</p>
          )}
          <div
            className="trace"
            data-view={s ? (tab === 1 ? "saves" : "events") : undefined}
          >
            {timeline.slice(0, limit).map(({ r, part }, i) =>
              part ? (
                <div className="moment" data-kind={part.kind} key={"part" + i}>
                  {stamp(part.at)} ·{" "}
                  {part.kind === "running"
                    ? tr("작업", "Work")
                    : labels()[part.kind]}{" "}
                  · {seconds(part.to - part.at)}
                </div>
              ) : !r ? null : (
                <div
                  key={r.id}
                  className={s ? undefined : "versionRow"}
                  aria-current={selected === r.id}
                  onMouseMove={s ? undefined : () => preview(r.id)}
                  onMouseLeave={s ? undefined : () => preview(undefined)}
                >
                  {s ? (
                    <FileLine
                      r={r}
                      fromTimeline={tab === 0}
                      onClick={() => go({ file: r.id })}
                    />
                  ) : (
                    <>
                      <button
                        className="versionTime"
                        aria-pressed={selected === r.id}
                        onClick={() => {
                          preview(undefined);
                          choose(r.id);
                        }}
                      >
                        {versionStamp(r).replace(
                          / (\d{2}:\d{2}:\d{2})$/,
                          "\n$1",
                        )}
                      </button>
                      <Chips r={r} />
                      {comparison(r, series) ?? <small />}
                      {byRow.has(r.id) ? (
                        <button
                          onClick={() => go({ session: byRow.get(r.id)!.id })}
                        >
                          {tr("이 세션 보기", "View this session")}{" "}
                          <Icon name="arrow" />
                        </button>
                      ) : (
                        <small>
                          {historical(r)
                            ? tr("과거 작업", "Past work")
                            : tr("연결된 세션 없음", "No linked session")}
                        </small>
                      )}
                    </>
                  )}
                </div>
              ),
            )}
          </div>
          {timeline.length > limit && (
            <button onClick={() => more(limit + 30)}>
              {tr("이전 기록 더 보기", "Load earlier records")}
            </button>
          )}
        </>
      )}
    </section>
  );
}

function grouped(rows: Row[]) {
  const parent = new Map<number, Row[]>(),
    forks = new Map<number, number>();
  for (const r of rows)
    if (r.previous != null && liveVersion(r))
      forks.set(r.previous, (forks.get(r.previous) ?? 0) + 1);
  const groups: Row[][] = [];
  for (const r of rows) {
    const prior =
      r.previous != null && forks.get(r.previous) === 1 && liveVersion(r)
        ? parent.get(r.previous)
        : undefined;
    const group = prior && ext(prior[0]) === ext(r) ? prior : [];
    if (!group.length) groups.push(group);
    group.push(r);
    if (liveVersion(r)) parent.set(r.id, group);
  }
  return groups.sort((a, b) => b.at(-1)!.id - a.at(-1)!.id);
}
// Resolve only displayed cards. Icon handles are local, revocable and
// never stored in a work session.
function SessionChanges({
  session,
  rows,
}: {
  session: Session;
  rows: Map<number, Row>;
}) {
  let add = 0,
    remove = 0;
  for (const id of session.rows) {
    const r = rows.get(id);
    if (!r || r.correction) continue;
    const o = r.record.observation;
    if (analysisLimit(o.limits) || o.state !== "changed") continue;
    add += o.changes?.characters_added ?? 0;
    remove += o.changes?.characters_removed ?? 0;
  }
  return add || remove ? (
    <span className="chips sessionChanges">
      {!!add && <span data-tone="green">+{quantity(add, "자", "char")}</span>}
      {!!remove && (
        <span data-tone="red">−{quantity(remove, "자", "char")}</span>
      )}
    </span>
  ) : null;
}

/** Time, state, saves and breaks of a listed session. */
export function SessionLine({ s, note }: { s: Session; note?: ReactNode }) {
  return (
    <small>
      {s.title && stamp(began(s)) + " · "}
      {s.state !== "ended" && <>{labels()[s.state]} · </>}
      {tr("저장", "Saves")} {s.rows.length}
      {tr("건", "")}
      {note}
      {duration(s, false) > 0 &&
        tr(" · 휴식 ", " · Break ") + seconds(duration(s, false))}
    </small>
  );
}
function LastApps({ session: s }: { session: Session }) {
  const id = s.captures.at(-1);
  const [items, set] = useState<{ name: string; iconKey?: string | null }[]>(
    [],
  );
  useEffect(() => {
    if (!id) return;
    let mounted = true;
    invoke<Preview>("preview_session_apps", {
      project: s.project,
      sessionId: id,
    }).then(
      (v) => {
        if (!mounted) return;
        const front = (a: Preview["payload"]["apps"][number]) =>
          a.foreground.reduce((n, [l, r]) => n + r - l, 0);
        set(
          [...v.payload.apps]
            .sort((a, b) => front(b) - front(a))
            .map((a) => ({ name: a.name, iconKey: v.icons?.[a.id] }))
            .filter((a) => a.iconKey)
            .slice(0, 3),
        );
      },
      () => {
        if (mounted) set([]);
      },
    );
    return () => {
      mounted = false;
    };
  }, [id, s.project]);
  return (
    <>
      {items.map((a, i) => (
        <AppTile key={i} {...a} />
      ))}
    </>
  );
}
function AppTotals({ list }: { list: Session[] }) {
  const [totals, set] =
    useState<{ name: string; ms: number; iconKey?: string | null }[]>();
  const [missed, skip] = useState(false);
  const [open, toggle] = useState(false);
  const identity = JSON.stringify(list.flatMap((s) => s.captures));
  const project = list[0]?.project;
  useEffect(() => {
    if (!open) return;
    let ok = true;
    const result = new Map<
      string,
      { name: string; ms: number; iconKey?: string | null }
    >();
    async function calculate() {
      set(undefined);
      skip(false);
      for (const id of JSON.parse(identity) as string[]) {
        if (!ok) return;
        try {
          const v = await invoke<Preview>("preview_session_apps", {
            project,
            sessionId: id,
          });
          for (const a of v.payload.apps) {
            if (!a.running.length) continue;
            const item = result.get(a.name) ?? {
              name: a.name,
              ms: 0,
              iconKey: v.icons?.[a.id],
            };
            item.ms += a.running.reduce(
              (acc, [start, end]) => acc + Math.max(0, end - start),
              0,
            );
            result.set(a.name, item);
          }
        } catch {
          if (ok) skip(true);
        }
      }
      if (ok) set([...result.values()].sort((a, b) => b.ms - a.ms));
    }
    void calculate();
    return () => {
      ok = false;
    };
  }, [identity, project, open]);
  return (
    <details className="archive" onToggle={(e) => toggle(e.currentTarget.open)}>
      <summary>{tr("앱별 합계 실행 시간", "Total runtime by app")}</summary>
      {open && (
        <>
          <small>
            {tr(
              "완료한 앱 기록을 이름별로 합산해요. 앱을 동시에 실행한 시간은 겹칠 수 있어요.",
              "Totals completed records by app name. Runtime can overlap across apps.",
            )}
          </small>
          {missed && (
            <p>
              {tr(
                "삭제되었거나 열 수 없는 구간은 제외했어요.",
                "Deleted or unreadable intervals are excluded.",
              )}
            </p>
          )}
          {!totals ? (
            <p>{tr("시간을 계산하고 있어요…", "Calculating time…")}</p>
          ) : !totals.length ? (
            <p>{tr("확인된 앱 기록이 없어요.", "No app records found.")}</p>
          ) : (
            totals.map((a) => (
              <div className="row appname" key={a.name}>
                <AppTile name={a.name} iconKey={a.iconKey} />
                <b>{a.name}</b>
                <meter
                  min={0}
                  max={Math.max(1, totals[0].ms)}
                  value={a.ms}
                  aria-label={a.name}
                />
                <small>{seconds(a.ms)}</small>
              </div>
            ))
          )}
        </>
      )}
    </details>
  );
}
function Stats({
  byRow,
  through,
  since,
  list,
  rows,
  select,
  show,
}: {
  byRow: Map<number, Session>;
  through: string;
  since: string;
  list: Session[];
  rows: Row[];
  select: (v: string) => void;
  show: (t: Target) => void;
}) {
  const days = new Map<string, { ms: number; count: number; gap: boolean }>();
  for (const s of list) {
    const k = date(began(s));
    const day = days.get(k) ?? { ms: 0, count: 0, gap: false };
    day.ms += duration(s);
    day.count++;
    day.gap ||= s.parts.some((part) => part.kind === "gap");
    days.set(k, day);
  }
  const outside = rows.filter((r) => !byRow.has(r.id)).length;
  const all = [...days].sort(([a], [b]) => b.localeCompare(a));
  const peak = all.reduce((v, [, d]) => Math.max(v, d.ms), 0);
  const axis =
    [1, 5, 15, 30, 60, 120, 240, 480, 720, 1440].find(
      (m) => m * 60000 >= peak,
    ) ?? Math.ceil(peak / 3600000) * 60;
  const cursor = new Date(through + "T12:00:00");
  const recent: string[] = [];
  for (let i = 0; i < 28 && Number.isFinite(+cursor); i++) {
    const key = date(+cursor);
    if (since && key < since) break;
    recent.unshift(key);
    cursor.setDate(cursor.getDate() - 1);
  }
  const count = recent.filter((k) => (days.get(k)?.ms ?? 0) > 0).length;
  return (
    <>
      <div className="figures">
        {[
          [list.length + tr("회", ""), tr("세션", "Sessions")],
          [
            seconds(list.reduce((v, s) => v + duration(s), 0)),
            tr("작업 시간", "Work time"),
          ],
          [
            seconds(list.reduce((v, s) => v + duration(s, false), 0)),
            tr("휴식", "Break"),
          ],
          [
            rows.length.toLocaleString(locale()) + tr("건", ""),
            tr("전체 저장본", "Total saves"),
          ],
        ].map(([v, label]) => (
          <div key={label}>
            <small>{label}</small>
            <b>{v}</b>
          </div>
        ))}
      </div>
      <small className="saveSources">
        {tr("세션 내 ", "In sessions ")}
        {(rows.length - outside).toLocaleString(locale())}
        {tr("건 · 세션 밖 ", " · Outside sessions ")}
        {outside.toLocaleString(locale())}
        {tr("건 (가져온 기록 등)", " (including imports)")}
      </small>
      {!!recent.length && (
        <section className="workDays">
          <div className="spread">
            <b>
              {tr("작업한 날 ", "Active days ")}
              {count}
              {tr("일", "")}
            </b>
            <small>
              {recent[0]} – {through}
            </small>
          </div>
          <div className="dayTiles">
            {recent.map((k) => {
              const day = days.get(k);
              const minutes = (day?.ms ?? 0) / 60000;
              const caption =
                k +
                " · " +
                (day
                  ? seconds(day.ms) +
                    " · " +
                    quantity(day.count, "회", "session") +
                    (day.gap
                      ? tr(" · 일부 확인 불가", " · Partly unknown")
                      : "")
                  : tr("기록 없음", "No records"));
              return (
                <button
                  key={k}
                  data-level={
                    minutes === 0
                      ? 0
                      : minutes < 15
                        ? 1
                        : minutes < 30
                          ? 2
                          : minutes < 45
                            ? 3
                            : 4
                  }
                  data-gap={day?.gap}
                  title={caption}
                  aria-label={caption}
                  disabled={!day}
                  onClick={() => select(k)}
                />
              );
            })}
          </div>
          <small>
            {tr(
              "세션 시작일 기준 · 작업 시간  15분 미만 / 15분 / 30분 / 45분 이상",
              "By session start · Work time  <15 / 15 / 30 / 45+ min",
            )}
            {recent.some((k) => days.get(k)?.gap) &&
              tr(
                " · 빗금은 일부 확인 불가",
                " · Stripes indicate missing time",
              )}
          </small>
        </section>
      )}
      <div className="spread">
        <h3>{tr("시작일별 작업 시간", "Work time by start date")}</h3>
        <small>
          {tr("눈금 범위 ", "Scale ")}0 – {quantity(axis, "분", "minute")}
        </small>
      </div>
      {all.length ? (
        all.slice(0, 31).map(([d, { ms: v }]) => (
          <button className="daybar" key={d} onClick={() => select(d)}>
            <small>{d}</small>
            <span>
              <i style={{ width: (100 * v) / (axis * 60000) + "%" }} />
            </span>
            {seconds(v)}
          </button>
        ))
      ) : (
        <small>
          {tr("아직 기록된 작업 시간이 없어요.", "No work time recorded yet.")}
        </small>
      )}
      <h3>{tr("자주 저장한 파일", "Frequently saved files")}</h3>
      {grouped(rows)
        .sort((a, b) => b.length - a.length)
        .slice(0, 5)
        .map((g) => (
          <FileLine
            key={g[0].id}
            r={g.at(-1)!}
            count={g.length}
            onClick={() => show({ file: g.at(-1)!.id })}
          />
        ))}
      {list.some((s) => s.captures.length > 0) && <AppTotals list={list} />}
    </>
  );
}
export function JournalView({
  panel,
  scenes,
  importButton,
  openImport,
  view,
  j,
  p,
  path,
  past,
  showRows,
  act,
  live,
  stale,
  children,
}: {
  j: Journal;
  p: Project;
  panel: Panel;
  scenes: boolean;
  importButton: ReactNode;
  openImport: () => void;
  view: () => void;
  path: string;
  past: boolean;
  showRows: boolean;
  act: Action;
  live?: Live;
  stale: boolean;
  children: (page?: "all" | "stats") => ReactNode;
}) {
  const [data, set] = useState<Session[]>([]),
    [error, fail] = useState(false),
    [retry, again] = useState(0);
  const [page, tab] = useState(path ? 1 : 0),
    [query, search] = useState(""),
    [period, range] = useState(""),
    [start, from] = useState(""),
    [stop, to] = useState(""),
    [format, filter] = useState(""),
    [limit, more] = useState(8),
    [reverse, sort] = useState(false),
    [source, choose] = useState("");
  const indexedRows = useMemo(
    () => new Map(p.rows.map((r) => [r.id, r])),
    [p.rows],
  );
  const active = j.active[p.id];
  const route = panel.view,
    screen = route.screen;
  const [loaded, mark] = useState<number>();
  const [tools, open] = useState(false);
  const wording = useText();
  const parts = useJournalParts({
    panel,
    journal: j,
    project: p,
    sessions: data,
    loaded,
    error,
    stale,
    scenes,
    retry: () => again(retry + 1),
    limit,
    more,
    log: children,
  });
  useLayoutEffect(() => {
    if (screen === "sessions" || screen === "files" || screen === "stats") {
      tab(screen === "files" ? 1 : screen === "stats" ? 2 : 0);
      open(false);
    }
  }, [route]);
  useEffect(() => {
    if (screen !== "result" && screen !== "file") return;
    const escape = (e: KeyboardEvent) => {
      if (
        e.key === "Escape" &&
        !e.defaultPrevented &&
        !document.querySelector("dialog[open]") &&
        !(e.target instanceof HTMLInputElement)
      )
        panel.back();
    };
    document.addEventListener("keydown", escape);
    return () => document.removeEventListener("keydown", escape);
  }, [panel, screen]);
  useEffect(() => {
    let ok = true;
    invoke<Session[]>("work_history", { id: p.id }).then(
      (v) => {
        if (ok) {
          set(v);
          mark(j.revision);
          fail(false);
        }
      },
      () => ok && fail(true),
    );
    return () => {
      ok = false;
    };
  }, [p.id, j.revision, retry]);
  useEffect(() => {
    if (path || showRows) {
      tab(1);
      search("");
      filter("");
      range("");
      choose("");
    }
  }, [path, past, showRows]);
  useEffect(() => more(8), [page, query, period, format, start, stop, source]);
  const list = active
    ? [active, ...data.filter((s) => s.id !== active.id)]
    : data;
  const byRow = new Map<number, Session>();
  for (const item of list) for (const id of item.rows) byRow.set(id, item);
  const q = query.trim().toLowerCase();
  const min = new Date();
  min.setDate(min.getDate() - Number(period || 1) + 1);
  function within(t: string) {
    return (
      !period ||
      (period === "custom"
        ? !!t && (!start || t >= start) && (!stop || t <= stop)
        : t >= date(+min) && t <= date(Date.now()))
    );
  }
  const rows = p.rows.filter(
    (r) =>
      inLocation(r, path, past) &&
      (page !== 1 || !format || ext(r) === format) &&
      (page !== 1 ||
        !source ||
        (source === "old"
          ? !byRow.has(r.id)
          : source === "import"
            ? historical(r)
            : byRow.has(r.id))) &&
      (page === 2 || currentPath(r).toLowerCase().includes(q)) &&
      (!period ||
        within(
          (localSaveTime(r) ?? r.record.observation.date ?? "").slice(0, 10),
        )),
  );
  const groups = page === 1 ? grouped(rows) : [];
  const match = new Set(rows.map((r) => byRow.get(r.id)?.id));
  const sessions = list.filter(
    (s) =>
      within(date(began(s))) &&
      (!path || match.has(s.id)) &&
      (page === 2 ||
        !q ||
        s.title.toLowerCase().includes(q) ||
        match.has(s.id)),
  );
  if (reverse) {
    groups.reverse();
    sessions.reverse();
  }
  const go = (v: Target) =>
    "session" in v
      ? panel.move(
          v.session === active?.id
            ? { screen: "record" }
            : { screen: "result", session: v.session },
        )
      : panel.move({ screen: "file", file: v.file });
  const extra = p.rows.filter((r) => !byRow.has(r.id)).length;
  const browsing = ["sessions", "files", "stats", "scenes"].includes(screen);
  const imp = p.importState;
  const selected =
    route.screen === "result"
      ? data.find((s) => s.id === route.session)
      : undefined;
  const row =
    route.screen === "file"
      ? p.rows.find((r) => r.id === route.file)
      : undefined;
  if (screen === "result" || screen === "file") {
    const waiting =
      screen === "result" &&
      ((!selected && loaded !== j.revision) ||
        (route.screen === "result" && active?.id === route.session));
    if ((!selected && !row) || error || j.error || stale || waiting) {
      return (
        <div className="journal">
          <p role="status">
            {!error && !j.error && !stale && waiting
              ? tr("세션 확인 중…", "Checking session…")
              : tr("기록을 확인할 수 없어요.", "Couldn’t load this record.")}
          </p>
          <div className="actions">
            <button onClick={() => again(retry + 1)}>
              {tr("다시 확인", "Recheck")}
            </button>
            <button onClick={panel.back}>{tr("돌아가기", "Back")}</button>
          </div>
        </div>
      );
    }
    return (
      <Detail
        key={selected?.id ?? row?.id}
        parts={parts.detail}
        panel={panel}
        pending={p.pending}
        s={selected}
        row={row}
        rows={p.rows}
        byRow={byRow}
        go={go}
        back={panel.back}
        stale={stale}
        act={act}
      />
    );
  }
  if (parts.screen !== undefined) return parts.screen;
  if (!browsing) return null;
  if (loaded === undefined && !error)
    return <p role="status">{tr("기록 불러오는 중…", "Loading records…")}</p>;
  return (
    <section className="journal">
      <div className="spread">
        <div
          className="switches"
          role="group"
          aria-label={tr("작업 기록 보기", "View work log")}
        >
          {[
            tr("세션별", "Sessions"),
            tr("파일별", "By file"),
            tr("통계", "Stats"),
            ...(scenes ? [tr("장면", "Scenes")] : []),
          ].map((label, i) => (
            <button
              key={label}
              aria-pressed={screen === "scenes" ? i === 3 : i === page}
              onClick={() => {
                panel.move(
                  {
                    screen: (["sessions", "files", "stats", "scenes"] as const)[
                      i
                    ],
                  },
                  true,
                );
                filter("");
                choose("");
                search("");
                open(false);
              }}
            >
              <Icon
                name={
                  i === 0
                    ? "history"
                    : i === 1
                      ? "doc"
                      : i === 3
                        ? "tile"
                        : "chart"
                }
              />
              {label}
            </button>
          ))}
        </div>
        {screen === "sessions" && !active && importButton}
        {screen === "files" && (
          <button
            className="border"
            onClick={() => open(!tools)}
            aria-expanded={tools}
          >
            <Icon name="settings" />
            {wording("journal.tools", "저장본 분석", "Save analysis")}
          </button>
        )}
      </div>
      {imp && screen === "sessions" && (
        <div className="notice">
          {importResult(imp)}
          <button onClick={openImport}>
            {tr("처리 내역 보기", "View processing details")}
          </button>
          {!!imp.report.new_versions && (
            <button onClick={view}>
              {tr("가져온 파일 보기", "View imported files")}
            </button>
          )}
        </div>
      )}
      {screen === "files" && tools && (
        <div className="legacy">
          <div className="fullLog">
            {children(page === 2 ? "stats" : "all")}
          </div>
        </div>
      )}
      {screen !== "scenes" && !tools && (
        <>
          <div className="filters">
            {page !== 2 && (
              <input
                type="search"
                aria-label={tr("기록 검색", "Search records")}
                placeholder={
                  page
                    ? tr("파일 이름 또는 폴더", "File or folder name")
                    : tr(
                        "세션 이름 또는 파일 검색",
                        "Search session names or files",
                      )
                }
                value={query}
                onChange={(e) => search(e.target.value)}
              />
            )}
            <select
              aria-label={tr("기간", "Period")}
              value={period}
              onChange={(e) => range(e.target.value)}
            >
              <option value="">{tr("전체 기간", "All time")}</option>
              <option value="1">{tr("오늘", "Today")}</option>
              <option value="7">{tr("최근 7일", "Last 7 days")}</option>
              <option value="30">{tr("최근 30일", "Last 30 days")}</option>
              <option value="custom">{tr("직접 선택", "Custom")}</option>
            </select>
            {period === "custom" && (
              <>
                <input
                  type="date"
                  aria-label={tr("시작일", "Start date")}
                  value={start}
                  onChange={(e) => from(e.target.value)}
                />
                <input
                  type="date"
                  aria-label={tr("종료일", "End date")}
                  value={stop}
                  onChange={(e) => to(e.target.value)}
                />
              </>
            )}
            {page === 1 && (
              <>
                <select
                  value={format}
                  aria-label={tr("파일 형식", "File format")}
                  onChange={(e) => filter(e.target.value)}
                >
                  <option value="">{tr("모든 형식", "All formats")}</option>
                  {[...new Set(p.rows.map(ext))].map((v) => (
                    <option key={v}>{v}</option>
                  ))}
                </select>
                <select
                  value={source}
                  aria-label={tr("기록 종류", "Record type")}
                  onChange={(e) => choose(e.target.value)}
                >
                  <option value="">{tr("전체 기록", "All records")}</option>
                  <option value="session">
                    {tr("세션 기록", "Session records")}
                  </option>
                  <option value="old">
                    {tr("세션 밖 기록", "Outside sessions")}
                  </option>
                  <option value="import">
                    {tr("가져온 기록", "Imported records")}
                  </option>
                </select>
              </>
            )}
            {page !== 2 && (
              <button onClick={() => sort(!reverse)}>
                {reverse
                  ? tr("오래된순", "Oldest first")
                  : tr("최신순", "Newest first")}
                <Icon name={reverse ? "up" : "down"} />
              </button>
            )}
          </div>
          {error && (
            <button onClick={() => again(retry + 1)}>
              {tr(
                "세션을 불러오지 못했어요 · 다시 시도",
                "Could not load sessions · Retry",
              )}
            </button>
          )}
          {!!p.pending && (
            <p role="status">
              {tr("파일", "Files")} {p.pending}
              {tr("개 분석 중…", " being analyzed…")}
            </p>
          )}
          {page === 1 && !!groups.length && (
            <div className="fileHead" aria-hidden="true">
              <small>{tr("파일", "File")}</small>
              <small>{tr("최근 저장본의 변화", "Latest change")}</small>
            </div>
          )}
          {page === 0 ? (
            sessions.slice(0, limit).map((s, i) => (
              <div key={s.id}>
                {(!i || day(began(s)) !== day(began(sessions[i - 1]))) && (
                  <h3 className="dateTag">{day(began(s))}</h3>
                )}
                <button
                  data-return-key={"session-" + s.id}
                  className="sessionRow"
                  onClick={() => go({ session: s.id })}
                >
                  <span className="medal" data-state={s.state}>
                    <Icon
                      name={
                        s.state === "running"
                          ? "play"
                          : s.state === "ended"
                            ? "history"
                            : "pause"
                      }
                    />
                  </span>
                  <span className="fileInfo">
                    <b title={s.title}>
                      {s.title ||
                        stamp(began(s)) +
                          " – " +
                          (active === s ? tr("지금", "Now") : stamp(end(s)))}
                    </b>
                    <SessionLine s={s} note={parts.sessionNote?.(s)} />
                  </span>
                  <SessionChanges session={s} rows={indexedRows} />
                  {active === s &&
                    live?.apps
                      ?.slice(0, 3)
                      .map((a) => (
                        <AppTile key={a.id} name={a.name} iconKey={a.iconKey} />
                      ))}
                  {active !== s && s.captures.length > 0 && (
                    <LastApps session={s} />
                  )}
                  <span className="miniTime">
                    {timer(duration(s))}
                    {s.parts.length > 1 && <Strip s={s} />}
                  </span>
                  <Icon name="arrow" />
                </button>
              </div>
            ))
          ) : page === 1 ? (
            groups
              .slice(0, limit)
              .map((g) => (
                <FileLine
                  key={g[0].id}
                  r={g.at(-1)!}
                  count={g.length}
                  onClick={() => go({ file: g.at(-1)!.id })}
                />
              ))
          ) : (
            <Stats
              byRow={byRow}
              through={(period === "custom" && stop) || date(Date.now())}
              since={period === "custom" ? start : period ? date(+min) : ""}
              rows={rows}
              list={sessions}
              show={go}
              select={(v) => {
                search("");
                range("custom");
                from(v);
                to(v);
                panel.move({ screen: "sessions" }, true);
              }}
            />
          )}
          {page !== 2 &&
            (!(page ? groups : sessions).length ? (
              <div className="noData">
                <Icon name="history" />
                {q || period || path || format || source
                  ? tr("조건에 맞는 기록이 없어요.", "No matching records.")
                  : page
                    ? tr(
                        "저장한 파일이 여기에 표시돼요.",
                        "Saved files appear here.",
                      )
                    : tr(
                        "기록을 시작하면 첫 세션이 생겨요.",
                        "Start recording to create your first session.",
                      )}
              </div>
            ) : (
              (page ? groups : sessions).length > limit && (
                <button className="border" onClick={() => more(limit + 16)}>
                  {tr("기록 더 보기", "Show more records")}
                </button>
              )
            ))}
          {page === 0 && extra > 0 && (
            <button
              className="loose"
              onClick={() => {
                panel.move({ screen: "files" }, true);
                choose("old");
                range("");
                search("");
              }}
            >
              <Icon name="folder" />
              {tr(
                "이전·가져온 기록 등 세션 밖 저장본",
                "Saves outside sessions, including earlier and imported records",
              )}{" "}
              {extra}
              {tr("건", "")}
              <Icon name="arrow" />
            </button>
          )}
        </>
      )}
    </section>
  );
}
