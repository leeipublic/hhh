import { displayDate, t, locale, language } from "./i18n.js";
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
import { localDetailText, localVersionDetail, rowTime } from "./workSummary";
import { importResult } from "./Import";
import { ProjectReport } from "./ProjectReport";
import { WindowImages } from "./WindowImages";
import { useSnapshot } from "./slots";
import { summary as optionSummary } from "./recordOptions";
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
export function day(timestamp: number) {
  const d = new Date();
  if (date(timestamp) === date(+d)) return t("journal.today");
  d.setDate(d.getDate() - 1);
  return date(timestamp) === date(+d)
    ? t("journal.yesterday")
    : language() === "ko"
      ? date(timestamp)
      : new Date(timestamp).toLocaleDateString(locale());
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
  running: t("journal.recording"),
  manual: t("journal.paused"),
  auto: t("journal.autoPause"),
  gap: t("journal.unknown"),
  ended: t("journal.completed"),
  recovered: t("journal.interrupted"),
});
function Strip({ s }: { s: Session }) {
  return (
    <div className="ribbon" aria-label={t("journal.workAndBreakPeriods")}>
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
  choices,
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
  choices?: ReturnType<typeof import("./useRecordingStart").useRecordingStart>;
  appsAfterIndex?: boolean;
}) {
  const s = j.active[p.id];
  const status = useSnapshot()?.media?.[p.id];
  const capturing = !!status?.tracks.some(
    (track) => track.state === "recording",
  );
  const skipped = p.inventory?.skipped ?? 0;
  const unreadable = p.inventory?.unreadable ?? 0;
  const unreadablePaths = (p.inventory?.unreadablePaths ?? []).slice(0, 3);
  const waiting = p.index?.ticket;
  if (waiting)
    return (
      <section className="nowCard indexWait" aria-live="polite">
        <h2>{t("journal.indexingProject")}</h2>
        <p>
          {t("journal.recordingWillStartAutomaticallyWhenIndexingFinishes")}
        </p>
        <progress aria-label={t("journal.indexingProgress")} />
        <small>
          {p.inventory
            ? t("journal.filesChecked") +
              (p.inventory.counts.checked ?? 0).toLocaleString() +
              (p.index?.remaining
                ? t("journal.preparing") + p.index.remaining
                : "")
            : t("journal.waitingToIndex")}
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
          {t("journal.cancelPendingStart")}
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
                t("journal.connecting")
              ) : s ? (
                <>
                  <i className={p.tracking ? "dot live" : "dot rest"} />
                  {labels()[s.state]}
                </>
              ) : p.index?.state === "failed" ? (
                t("journal.folderCheckFailed")
              ) : p.index &&
                (p.index.state === "queued" || p.index.state === "indexing") ? (
                t("journal.indexingProject")
              ) : (
                t("journal.readyToRecord")
              )}
            </h2>
            <Help label={t("journal.scopeAndSupportedFormats")}>
              {t("journal.recordsSavesInThisProjectAndIts")}
              <p>
                {t("journal.formatsFORMATS", {
                  FORMATS: String(FORMATS),
                })}
              </p>
              {!!counts?.formats.length && (
                <p>
                  {t("journal.thisFolder")} {counts.formats.join(", ")}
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
                  {t("journal.folderCheckFailedRetry")}
                </button>
              ) : counts === undefined ? (
                t("journal.checkingFiles")
              ) : (
                <>
                  <Icon name="doc" /> {t("journal.supportedFiles")}{" "}
                  {counts.candidates.toLocaleString(locale())}
                  {t("affix.items")}
                </>
              )}
            </small>
          ) : (
            <small>
              {stamp(began(s))} {t("affix.startDivider")}{" "}
              {choices?.active
                ? optionSummary({
                    ...choices.active,
                    apps,
                    images: !!status?.images && capturing,
                    video: !!status?.video && capturing,
                  })
                : s.apps
                  ? t("journal.filesAndApps")
                  : t("journal.filesOnly")}
              {t("affix.recorded")}
            </small>
          )}
        </div>
        {!s && appsAfterIndex && p.index?.state === "failed" && (
          <small className="indexNotice" role="status">
            {t("journal.appRecordingStartsOnceIndexingFinishes")}
          </small>
        )}
        {skipped > 0 && (
          <small className="indexNotice" role="status">
            {t("journal.skippedAnalysis", {
              count: skipped,
              shown: String(skipped.toLocaleString(locale())),
            })}
          </small>
        )}
        {unreadable > 0 && (
          <div className="indexNotice unreadableNotice" role="status">
            {unreadableNotice(unreadable, p.index?.state === "failed")}
            {unreadablePaths.length > 0 && (
              <ul aria-label={t("journal.filesNotOpened")}>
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
                <strong className="readout" aria-label={t("journal.workTime")}>
                  {timer(duration(s))}
                </strong>
                <small>
                  {t("journal.break")} {seconds(duration(s, false))}{" "}
                  {t("journal.saves")} {s.rows.length}
                  {t("affix.records")}
                </small>
              </>
            ) : choices ? (
              <div className="recordScope">
                <strong>
                  <Icon name="folder" /> {p.name}
                </strong>
                <span>{choices.scope}</span>
              </div>
            ) : (
              <div className="recordScope">
                <strong>
                  <Icon name="folder" />
                  {t("journal.projectFolder")}
                </strong>
                <span>
                  {t("journal.appActivity")}
                  {scope}
                </span>
                {scenes !== undefined && (
                  <span>
                    {t("journal.progressImages") +
                      (scenes === null
                        ? t("journal.checking")
                        : scenes
                          ? t("journal.enabled")
                          : t("journal.off"))}
                  </span>
                )}
              </div>
            )}
          </div>
          <div className="actions">
            {s ? (
              <>
                {!p.tracking && choices?.actions}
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
                  {p.tracking
                    ? t("journal.pause")
                    : choices
                      ? t("recordStart.resume")
                      : t("journal.resume")}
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
                  {choices
                    ? t("recordStart.finish")
                    : t("journal.stopRecording")}
                </button>
              </>
            ) : (
              children
            )}
          </div>
        </div>
        {choices?.status}
        {s && <Strip s={s} />}
        {s?.state === "auto" && (
          <small>
            {j.settings.enabled && j.settings.resume
              ? t("journal.recordingResumesWhenActivityIsDetected")
              : t("journal.pressResumeToKeepRecording")}
          </small>
        )}
        {apps && (
          <button
            disabled={busy}
            className="appOnly"
            onClick={() => act("stop_session_apps", { projectId: p.id })}
          >
            <Icon name="tile" />
            {t("journal.stopAppRecording")}
          </button>
        )}
        {!s && p.index?.state !== "failed" && counts?.candidates === 0 && (
          <small>{t("journal.supportedFilesAppearHereWhenSaved")}</small>
        )}
      </section>
      {!s ? (
        <div className="scopeLinks">
          <button onClick={settings}>
            <Icon name="settings" />
            {t("journal.recordingSettings")}
          </button>
          {scenes !== undefined && (
            <button
              disabled={!!choices && !choices.edit}
              onClick={() =>
                choices
                  ? choices.edit?.("files")
                  : panel.move({ screen: "scenes" })
              }
            >
              {t("journal.progressImageSettings")}
            </button>
          )}
        </div>
      ) : (
        <div className="journal recent">
          <h3>{t("journal.recentSaves")}</h3>
          {!!p.pending && <small>{t("journal.analyzingFiles")}</small>}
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
            <small>{t("journal.filesWillAppearHereWhenYouSave")}</small>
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
  r.record.observation.format?.toUpperCase() || t("journal.other");
function netChange(row: Row) {
  const c = row.record.observation.changes;
  if (!c) return;
  return (
    [
      [c.layers_net_change, t("journal.netLayers")],
      [c.worksheets_net_change, t("journal.netWorksheets")],
      [c.slides_net_change, t("journal.netSlides")],
      [c.nodes_net_change, t("journal.netNodes")],
    ] as const
  ).find(([value]) => value != null && value !== 0);
}

function Chips({ r, inList = false }: { r: Row; inList?: boolean }) {
  const o = r.record.observation,
    c = o.changes,
    add = c?.characters_added,
    del = c?.characters_removed;
  const safe = !r.correction && !analysisLimit(o.limits);
  const version = localVersionDetail(r);
  const local =
    version || (r.previous && o.state === "changed" ? localDetailText(r) : "");
  const net = safe && o.state === "changed" ? netChange(r) : undefined;
  return (
    <div className="chips">
      {safe &&
        o.state === "baseline" &&
        !summary(r).startsWith(t("journal.firstSave")) && (
          <span data-tone="gray">
            <Icon name="save" />
            {t("journal.firstSave")}
          </span>
        )}
      {safe && o.state === "changed" && (add || del) ? (
        <>
          {!!add && (
            <span data-tone="green">+{t("changes.added", { count: add })}</span>
          )}
          {!!del && (
            <span data-tone="red">−{t("changes.removed", { count: del })}</span>
          )}
        </>
      ) : net && net[0] != null ? (
        <>
          {net[1]}{" "}
          <span data-tone={net[0] > 0 ? "green" : "red"}>
            {net[0] > 0 ? "+" : "−"}
            {Math.abs(net[0]).toLocaleString(locale())}
            {t("affix.items")}
          </span>
          {c?.mask_changed != null && (
            <span>
              {c.mask_changed
                ? t("journal.maskChanged")
                : t("journal.maskUnchanged")}
            </span>
          )}
        </>
      ) : (
        <span data-tone="gray">
          <Icon name={o.state === "changed" ? "pencil" : "doc"} />
          {version
            ? o.source === "rescan"
              ? t("activityOverview.rescan")
              : o.state === "baseline"
                ? t("journal.firstSave")
                : t("log.fileChanged2")
            : summary(r)}
        </span>
      )}
      {local && (
        <span data-tone="gray">
          {t("activityOverview.localOnly")} {local}
        </span>
      )}
      {currentPath(r) !== r.relative && <span>{t("journal.moved")}</span>}
      {!inList && historical(r) && <span>{t("journal.imported")}</span>}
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
    t("journal.unknownDate");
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
          {historical(r) && t("journal.imported2")}
          {count != null && t("journal.saves2") + count + t("affix.records")}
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
    t("journal.unknownDate")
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
    t("journal.characters2"),
    t("journal.layers"),
    t("journal.slides"),
    t("journal.nodes"),
    t("journal.worksheets"),
  ][series.index];
  const visible = rows.slice(-24);
  const peak = Math.max(0, ...visible.map((r) => series.values.get(r.id) ?? 0));
  return (
    <div className="plot">
      <header className="spread">
        <b>{title}</b>
        <small>
          {t("journal.latest", { count: visible.length })} {t("journal.peak")}{" "}
          {peak.toLocaleString(locale())}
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
            (value == null ? t("journal.unknown2") : label);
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
    t("journal.chars"),
    t("journal.layers2"),
    t("journal.slides2"),
    t("journal.nodes2"),
    t("journal.worksheets2"),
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
        ? t("journal.appRecordDeletedOrUnavailable")
        : t("journal.loadingAppRecords")}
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
  const windowImages = useSnapshot()?.recordingChoices;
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
  const done = added.done ?? { label: t("journal.done"), solid: true };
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
      aria-label={s ? t("journal.sessionDetails") : t("journal.fileDetails")}
    >
      <div className="spread">
        <div className="detailTitle">
          <h2>
            {row
              ? filename(row)
              : s?.title ||
                (finished
                  ? t("journal.thisSession")
                  : t("journal.sessionResults"))}
          </h2>
          {row && (
            <small title={currentPath(row)}>
              {currentPath(row) !== filename(row) && currentPath(row) + " · "}
              {t("journal.saves3")} {versions.length}
              {t("affix.records")}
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
              ? t("journal.backToExplore")
              : t("journal.back")}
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
                {t("journal.rename")}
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
                  aria-label={t("journal.sessionName")}
                  maxLength={64}
                  placeholder={t("journal.sessionName")}
                  value={title}
                  onChange={(e) => rename(e.target.value)}
                />
                <button disabled={title === s.title} className="border">
                  {t("journal.saveName")}
                </button>
                <button
                  type="button"
                  onClick={() => {
                    edit(false);
                    rename(s.title);
                  }}
                >
                  {t("journal.cancel")}
                </button>
              </form>
            )}
            {added.actions}
          </div>
          <div className="summaryLine">
            <strong>
              <small>{t("journal.workTime")}</small>
              {timer(duration(s))}
            </strong>
            {!!versions.length && (
              <span>
                {t("journal.files", {
                  count: new Set(versions.map(currentPath)).size,
                })}
              </span>
            )}
            <span>
              {t("journal.break")} {seconds(duration(s, false))}
            </span>
            <span>
              {pending
                ? t("journal.analyzing")
                : t("journal.fileSaves") + s.rows.length + t("affix.records")}
            </span>
          </div>
          {added.summary}
          {!s.media && s.parts.length > 1 && <Strip s={s} />}
          {added.strip}
          {finished && (
            <small role="status">{t("journal.savedOnThisDevice")}</small>
          )}
          {!pending && !s.rows.length && (
            <div className="noSessionSaves">
              <p>{t("journal.yourWorkTimeWasRecordedNoFile")}</p>
              <details>
                <summary>{t("journal.missingASave")}</summary>
                <p>
                  {t("journal.saveASupportedFileFORMATSInThis", {
                    FORMATS: String(FORMATS),
                  })}
                </p>
              </details>
            </div>
          )}
          <div
            className="switches sessionViews"
            role="group"
            aria-label={t("journal.sessionView")}
          >
            {[
              s.media ? t("journal.workTimeline") : t("journal.timeline"),
              t("journal.files2"),
              t("journal.apps"),
            ].map((v, i) => (
              <button key={i} aria-pressed={tab === i} onClick={() => pick(i)}>
                {v}
              </button>
            ))}
          </div>
        </>
      )}
      {windowImages && s && tab === 0 && (
        <WindowImages
          key={s.id}
          project={s.project}
          session={s.id}
          showEmpty={!s.rows.length}
        />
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
          {!s.captures.length && !live && <p>{t("journal.noAppsRecorded")}</p>}
          {s.captures
            .filter((id) => id !== live?.id)
            .map((id, i) => (
              <section className="breakdown" key={id}>
                <h3>
                  {t("journal.appActivityPeriods")} {i + 1}
                </h3>
                <AppDetail id={id} project={s.project} />
              </section>
            ))}
        </>
      ) : (
        <>
          {!timeline.length && !!pending && (
            <p>{t("journal.analyzingFiles")}</p>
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
                    ? t("journal.work")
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
                          {t("journal.viewThisSession")} <Icon name="arrow" />
                        </button>
                      ) : (
                        <small>
                          {historical(r)
                            ? t("journal.pastWork")
                            : t("journal.noLinkedSession")}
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
              {t("journal.loadEarlierRecords")}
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
      {!!add && (
        <span data-tone="green">
          +{t("journal.characters", { count: add })}
        </span>
      )}
      {!!remove && (
        <span data-tone="red">
          −{t("journal.characters", { count: remove })}
        </span>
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
      {t("journal.saves3")} {s.rows.length}
      {t("affix.records")}
      {note}
      {duration(s, false) > 0 &&
        t("journal.break2") + seconds(duration(s, false))}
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
      <summary>{t("journal.totalRuntimeByApp")}</summary>
      {open && (
        <>
          <small>{t("journal.totalsCompletedRecordsByAppNameRuntime")}</small>
          {missed && (
            <p>{t("journal.deletedOrUnreadableIntervalsAreExcluded")}</p>
          )}
          {!totals ? (
            <p>{t("journal.calculatingTime")}</p>
          ) : !totals.length ? (
            <p>{t("journal.noAppRecordsFound")}</p>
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
          [list.length + t("affix.times"), t("journal.sessions2")],
          [
            seconds(list.reduce((v, s) => v + duration(s), 0)),
            t("journal.workTime"),
          ],
          [
            seconds(list.reduce((v, s) => v + duration(s, false), 0)),
            t("journal.break"),
          ],
          [
            rows.length.toLocaleString(locale()) + t("affix.records"),
            t("journal.totalSaves"),
          ],
        ].map(([v, label]) => (
          <div key={label}>
            <small>{label}</small>
            <b>{v}</b>
          </div>
        ))}
      </div>
      <small className="saveSources">
        {t("journal.inSessions")}
        {(rows.length - outside).toLocaleString(locale())}
        {t("journal.outsideSessions")}
        {outside.toLocaleString(locale())}
        {t("journal.includingImports")}
      </small>
      {!!recent.length && (
        <section className="workDays">
          <div className="spread">
            <b>
              {t("journal.activeDays")}
              {count}
              {t("affix.days")}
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
                    t("journal.sessions", { count: day.count }) +
                    (day.gap ? t("journal.partlyUnknown") : "")
                  : t("journal.noRecords"));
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
            {t("journal.bySessionStartWorkTime1515")}
            {recent.some((k) => days.get(k)?.gap) &&
              t("journal.stripesIndicateMissingTime")}
          </small>
        </section>
      )}
      <div className="spread">
        <h3>{t("journal.workTimeByStartDate")}</h3>
        <small>
          {t("journal.scale")}0 – {t("journal.minutes", { count: axis })}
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
        <small>{t("journal.noWorkTimeRecordedYet")}</small>
      )}
      <h3>{t("journal.frequentlySavedFiles")}</h3>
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
    let timer: number | undefined;
    const load = (attempt: number) => {
      void invoke<Session[]>("work_history", {
        id: p.id,
        retryMedia: attempt > 0,
      }).then(
        (v) => {
          if (!ok) return;
          set(v);
          mark(j.revision);
          fail(false);
          if (attempt < 2 && v.some((s) => s.mediaPending)) {
            timer = window.setTimeout(
              () => load(attempt + 1),
              500 * (attempt + 1),
            );
          }
        },
        () => {
          if (ok && !attempt) fail(true);
        },
      );
    };
    load(0);
    return () => {
      ok = false;
      window.clearTimeout(timer);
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
              ? t("journal.checkingSession")
              : t("journal.couldnTLoadThisRecord")}
          </p>
          <div className="actions">
            <button onClick={() => again(retry + 1)}>
              {t("journal.recheck")}
            </button>
            <button onClick={panel.back}>{t("journal.back")}</button>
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
    return <p role="status">{t("journal.loadingRecords")}</p>;
  return (
    <section className="journal">
      <div className="spread">
        <div
          className="switches"
          role="group"
          aria-label={t("journal.viewWorkLog")}
        >
          {[
            t("journal.sessions3"),
            t("journal.byFile"),
            t("journal.stats"),
            ...(scenes ? [t("journal.scenes")] : []),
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
        <ProjectReport projectId={p.id} recording={!!active || p.tracking} />
        {screen === "sessions" && !active && importButton}
        {screen === "files" && (
          <button
            className="border"
            onClick={() => open(!tools)}
            aria-expanded={tools}
          >
            <Icon name="settings" />
            {wording("journal.tools")}
          </button>
        )}
      </div>
      {imp && screen === "sessions" && (
        <div className="notice">
          {importResult(imp)}
          <button onClick={openImport}>
            {t("journal.viewProcessingDetails")}
          </button>
          {!!imp.report.new_versions && (
            <button onClick={view}>{t("journal.viewImportedFiles")}</button>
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
                aria-label={t("journal.searchRecords")}
                placeholder={
                  page
                    ? t("journal.fileOrFolderName")
                    : t("journal.searchSessionNamesOrFiles")
                }
                value={query}
                onChange={(e) => search(e.target.value)}
              />
            )}
            <select
              aria-label={t("journal.period")}
              value={period}
              onChange={(e) => range(e.target.value)}
            >
              <option value="">{t("journal.allTime")}</option>
              <option value="1">{t("journal.today")}</option>
              <option value="7">{t("journal.last7Days")}</option>
              <option value="30">{t("journal.last30Days")}</option>
              <option value="custom">{t("journal.custom")}</option>
            </select>
            {period === "custom" && (
              <>
                <input
                  type="date"
                  aria-label={t("journal.startDate")}
                  value={start}
                  onChange={(e) => from(e.target.value)}
                />
                <input
                  type="date"
                  aria-label={t("journal.endDate")}
                  value={stop}
                  onChange={(e) => to(e.target.value)}
                />
              </>
            )}
            {page === 1 && (
              <>
                <select
                  value={format}
                  aria-label={t("journal.fileFormat")}
                  onChange={(e) => filter(e.target.value)}
                >
                  <option value="">{t("journal.allFormats")}</option>
                  {[...new Set(p.rows.map(ext))].map((v) => (
                    <option key={v}>{v}</option>
                  ))}
                </select>
                <select
                  value={source}
                  aria-label={t("journal.recordType")}
                  onChange={(e) => choose(e.target.value)}
                >
                  <option value="">{t("journal.allRecords")}</option>
                  <option value="session">{t("journal.sessionRecords")}</option>
                  <option value="old">{t("journal.outsideSessions2")}</option>
                  <option value="import">{t("journal.importedRecords")}</option>
                </select>
              </>
            )}
            {page !== 2 && (
              <button onClick={() => sort(!reverse)}>
                {reverse ? t("journal.oldestFirst") : t("journal.newestFirst")}
                <Icon name={reverse ? "up" : "down"} />
              </button>
            )}
          </div>
          {error && (
            <button onClick={() => again(retry + 1)}>
              {t("journal.couldNotLoadSessionsRetry")}
            </button>
          )}
          {!!p.pending && (
            <p role="status">
              {t("journal.files2")} {p.pending}
              {t("journal.beingAnalyzed")}
            </p>
          )}
          {page === 1 && !!groups.length && (
            <div className="fileHead" aria-hidden="true">
              <small>{t("journal.file")}</small>
              <small>{t("journal.latestChange")}</small>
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
                          (active === s ? t("journal.now") : stamp(end(s)))}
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
                  ? t("journal.noMatchingRecords")
                  : page
                    ? t("journal.savedFilesAppearHere")
                    : t("journal.startRecordingToCreateYourFirstSession")}
              </div>
            ) : (
              (page ? groups : sessions).length > limit && (
                <button className="border" onClick={() => more(limit + 16)}>
                  {t("journal.showMoreRecords")}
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
              {t(
                "journal.savesOutsideSessionsIncludingEarlierAndImported",
              )}{" "}
              {extra}
              {t("affix.records")}
              <Icon name="arrow" />
            </button>
          )}
        </>
      )}
    </section>
  );
}
