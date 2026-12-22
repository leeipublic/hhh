import { t as localize, locale, language } from "./i18n.js";
import { useState, useEffect, useMemo, useRef, type ReactNode } from "react";
import { invoke, isTauri, Channel } from "@tauri-apps/api/core";
import { Formats, importResult } from "./Import";
import { Icon } from "./Icons";
import {
  type Project,
  type Live,
  type Counts,
  summary,
  inLocation,
  currentPath,
  connected,
  type Row,
} from "./log";
import { rowTime } from "./workSummary";

export function useSurvey(
  project: Project | undefined,
  exclusions: string,
  revision: number,
) {
  const id = project?.id,
    scope = project?.scopeRevision;
  const nativeIndex =
    !!project?.index && project.index.state !== "cleared" && !exclusions.trim();
  const [result, set] = useState<{ key: string; value: Counts | null }>();
  const [progress, update] = useState<{ key: string; checked: number }>();
  const key = JSON.stringify([id, scope, exclusions, revision]);
  useEffect(() => {
    if (!id || scope === undefined || nativeIndex || project?.tracking) return;
    let disposed = false;
    const timer = setTimeout(
      () => {
        update({ key, checked: 0 });
        invoke<Counts>("project_files", {
          id,
          revision: scope,
          progress: isTauri()
            ? new Channel<number>((checked) => {
                if (!disposed) update({ key, checked });
              })
            : undefined,
          exclusions: exclusions.split("\n").filter(Boolean),
        }).then(
          (value) => {
            if (!disposed) {
              update(undefined);
              set({ key, value });
            }
          },
          () => {
            if (!disposed) {
              update(undefined);
              set({ key, value: null });
            }
          },
        );
      },
      exclusions ? 420 : 80,
    );
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [id, scope, key, exclusions, nativeIndex, project?.tracking]);
  if (nativeIndex && !project?.inventory)
    return {
      counts: project?.index?.state === "failed" ? null : undefined,
      checked: undefined,
    };
  if ((project?.tracking || nativeIndex) && project?.inventory) {
    // A failed check keeps its last inventory, but nothing is scanning.
    const scanning =
      project.inventory.scanning && project.index?.state !== "failed";
    return {
      counts: scanning ? undefined : project.inventory.counts,
      checked: scanning ? project.inventory.counts.checked : undefined,
    };
  }
  return {
    counts: result?.key === key ? result.value : undefined,
    checked: progress?.key === key ? progress.checked : undefined,
  };
}
function startTime(date: Date) {
  if (language() !== "ko")
    return date.toLocaleTimeString(locale(), {
      hour: "numeric",
      minute: "2-digit",
    });
  const h = date.getHours();
  return (
    (h < 12 ? localize("recording.am") : localize("recording.pm")) +
    (h % 12 || 12) +
    localize("affix.hour") +
    String(date.getMinutes()).padStart(2, "0") +
    localize("recording.min")
  );
}
function clock(ms: number) {
  const n = Math.max(0, Math.floor(ms / 1000));
  return [Math.floor(n / 3600), Math.floor(n / 60) % 60, n % 60]
    .map((x) => String(x).padStart(2, "0"))
    .join(":");
}
export function Control({
  project: p,
  live,
  apps,
  command,
  stale,
  available,
  checked,
  counts,
  children,
  onImport,
  onStop,
  onRefresh,
  onView,
  problem,
}: {
  project: Project;
  live?: Live;
  apps: boolean;
  command?: string;
  stale: boolean;
  available?: boolean;
  checked?: number;
  counts?: Counts | null;
  children: ReactNode;
  onImport: () => void;
  onStop: () => void;
  onRefresh: () => void;
  onView: () => void;
  problem?: string;
}) {
  const running = p.tracking,
    paused = !running && p.startedAt != null,
    prep = command === "start_tracking";
  const stopping =
    command === "pause_tracking" || command === "stop_session_apps";
  const interrupted =
    apps && (!live || live.reason || live.age == null || live.age > 3000);
  const heading = stale
    ? localize("recording.recordingStatusUnavailable")
    : prep
      ? localize("recording.checkingFolder")
      : stopping
        ? localize("recording.requestingStop")
        : running
          ? interrupted
            ? localize("recording.recordingFilesCheckApps")
            : apps
              ? localize("recording.recordingFilesAndApps")
              : localize("recording.recordingFilesOnly")
          : problem
            ? localize("recording.couldNotStartFileRecording")
            : paused
              ? localize("recording.recordingPaused")
              : localize("recording.readyToRecord");
  const state = p.importState;
  return (
    <>
      <section className="control box">
        <div className="spread">
          <h2 aria-live="polite">
            {running && !stale && !interrupted && !stopping && (
              <i className="dot live" aria-hidden="true" />
            )}
            {heading}
          </h2>
          {!prep && (running || paused) && p.elapsedMs !== undefined && (
            <div className="watch">
              <small>
                {stale
                  ? localize("recording.atLastCheck")
                  : localize("recording.elapsed")}
              </small>
              <b className="clock">{clock(p.elapsedMs)}</b>
            </div>
          )}
        </div>
        <p>
          {stale
            ? localize("recording.noUpdatesSinceTheLastCheckWill")
            : prep
              ? localize("recording.checkingWhetherRecordingCanStart")
              : running
                ? (p.startedAt
                    ? startTime(new Date(p.startedAt)) + localize("affix.start")
                    : "") +
                  localize(
                    "recording.watchingSupportedFilesThroughoutThisFolder",
                  )
                : paused
                  ? localize(
                      "recording.previousRecordsAreKeptRestartingCreatesA",
                    )
                  : localize(
                      "recording.folderSelectedRecordingWillIncludeSubfolders",
                    )}
        </p>
        {!stale && !prep && !paused && p.scopeRevision !== undefined && (
          <div
            className={
              !counts?.candidates && counts !== undefined ? "warn" : "muted"
            }
          >
            {counts === undefined
              ? localize("recording.checkingSupportedFiles") +
                (checked
                  ? " · " +
                    checked.toLocaleString(locale()) +
                    localize("recording.checked")
                  : "")
              : counts === null
                ? localize("recording.someItemsAreUnavailableCheckFolderAccess")
                : counts.candidates
                  ? localize("recording.supportedFiles") +
                    counts.candidates.toLocaleString(locale()) +
                    localize("affix.itemDivider") +
                    counts.formats.join(", ")
                  : localize(
                      "recording.noSupportedFilesYetKeepRecordingTo",
                    )}{" "}
            <Formats />
            {!counts?.candidates && counts !== undefined && (
              <button onClick={onRefresh} className="link">
                {localize("recording.recheck")}
              </button>
            )}
          </div>
        )}
        {available === false && (
          <p>{localize("recording.thisVersionRecordsFilesOnly")}</p>
        )}
        {running && live?.stopped && (
          <p className="notice">
            {localize("recording.appRecordingStoppedPauseAndRestartRecording")}
          </p>
        )}
        <div className="actions">
          {children}
          {running && apps && (
            <button className="border" onClick={onStop} disabled={!!command}>
              {localize("recording.stopAppRecording")}
            </button>
          )}
          {!running && !prep && p.scopeRevision !== undefined && (
            <button className="border" onClick={onImport}>
              {localize("recording.importPastWork")}
            </button>
          )}
        </div>
        {running && !stale && (
          <p className="muted">
            {apps
              ? localize("recording.pausingStopsFileAndAppRecordingStopping")
              : localize("recording.savedRecordsAreKeptWhenPaused")}
          </p>
        )}
      </section>
      {state && (
        <div
          className={
            state.error || state.report.failed || !state.report.total
              ? "warn"
              : "notice"
          }
        >
          {importResult(state)}{" "}
          {state.report.finished_at && (
            <small>
              {new Date(state.report.finished_at).toLocaleString(locale())}{" "}
              {localize("recording.checked2")}
            </small>
          )}
          <button className="link" onClick={onImport}>
            {state.running
              ? localize("recording.viewProgress")
              : localize("recording.viewProcessingDetails")}
          </button>
          {!state.running && !!state.report.new_versions && (
            <button className="link" onClick={onView}>
              {localize("recording.viewWorkLog")}
            </button>
          )}
        </div>
      )}
    </>
  );
}

function origin(row: Row) {
  const { state, source } = row.record.observation;
  if (source === "historical_import") return localize("recording.pastWork");
  if (source === "rescan") return localize("recording.rescan");
  if (state === "baseline") return localize("recording.firstSeen");
  return localize("recording.saveDetected");
}
function when(row: Row, short = false) {
  const stamp = rowTime(row.record);
  return stamp
    ? short
      ? stamp.slice(11, 16)
      : stamp.slice(0, 16).replace("T", " ")
    : (row.record.observation.date ?? localize("recording.unknownDate"));
}
function changeText(row: Row) {
  return summary(row)
    .replace(/^본문 (\d+)자/, localize("recording.item1Characters"))
    .replace(/^레이어 \+(\d+)개/, localize("recording.item1LayersAdded"))
    .replace(/^레이어 -(\d+)개/, localize("recording.item1LayersRemoved"));
}
function FileDetail({ rows, row }: { rows: Row[]; row: Row }) {
  const [limit, setLimit] = useState(10);
  const versions = useMemo(() => {
    const ids = connected(rows, row.id);
    return rows.filter((r) => ids.has(r.id)).reverse();
  }, [rows, row.id]);
  return (
    <div className="fileDetail">
      <b>{currentPath(row)}</b>
      <p>
        {when(row)} · {origin(row)}
      </p>
      {currentPath(row) !== row.relative && (
        <p>
          {localize("recording.locationAtSave")} {row.relative}
        </p>
      )}
      <details>
        <summary>
          {localize("recording.historyOfThisFile")} {versions.length}
          {localize("affix.records")}
        </summary>
        <ol>
          {versions.slice(0, limit).map((r) => (
            <li key={r.id} aria-current={r.id === row.id}>
              <time>{when(r)}</time>
              {changeText(r)}
            </li>
          ))}
        </ol>
        {versions.length > limit && (
          <button className="border" onClick={() => setLimit((n) => n + 10)}>
            {localize("recording.showMoreSaves")}
          </button>
        )}
        <small>
          {localize("recording.onlyVersionsLinkedToTheSelectedRecord")}
        </small>
      </details>
    </div>
  );
}
type Page = "recent" | "all" | "stats";
export function FileLog({
  project,
  path,
  past,
  children,
  showRows,
}: {
  project: Project;
  path: string;
  past: boolean;
  children: (page?: "all" | "stats") => ReactNode;
  showRows: boolean;
}) {
  const [page, switchPage] = useState<Page>("recent");
  const [opened, expand] = useState<number[]>([]);
  const [pinned, pin] = useState<number[]>();
  const root = useRef<HTMLElement>(null);
  const rows = useMemo(
    () => project.rows.filter((row) => inLocation(row, path, past)),
    [project.rows, path, past],
  );
  const newest = rows.slice(-10).reverse();
  const recent = pinned
    ? rows.filter((row) => pinned.includes(row.id)).reverse()
    : newest;
  useEffect(() => {
    pin(undefined);
    expand([]);
  }, [project.id, path, past]);
  useEffect(() => {
    if (!showRows) return;
    switchPage("all");
    requestAnimationFrame(() =>
      root.current?.scrollIntoView({ block: "nearest" }),
    );
  }, [showRows]);
  if (project.scopeRevision === undefined)
    return (
      <div className="legacy">
        <div className="fullLog">{children()}</div>
      </div>
    );
  return (
    <section className="files" ref={root}>
      <div className="fileHead">
        <h2>
          {page === "recent"
            ? localize("recording.recentFileChanges")
            : page === "all"
              ? localize("recording.allFileRecords")
              : localize("recording.workStats")}{" "}
          · {page === "recent" ? recent.length : rows.length}
          {localize("affix.records")}
        </h2>
        <div
          className="switches"
          role="group"
          aria-label={localize("recording.viewFileRecords")}
        >
          {(["recent", "all", "stats"] as const).map((id, i) => (
            <button
              key={id}
              aria-pressed={page === id}
              onClick={() => switchPage(id)}
            >
              {
                [
                  localize("recording.recent"),
                  localize("recording.allRecords"),
                  localize("recording.stats"),
                ][i]
              }
            </button>
          ))}
        </div>
      </div>
      {!!project.pending && (
        <p role="status" className="notice">
          {localize("recording.files")} {project.pending}
          {localize("recording.beingChecked")}
        </p>
      )}
      <div hidden={page !== "recent"}>
        {!rows.length && !project.pending && (
          <p className="muted">
            {path
              ? localize("recording.noRecordsHereYet")
              : project.tracking
                ? localize("recording.waitingForChangesSaveAFileTo")
                : localize("recording.noFileRecordsYetImportPastWork")}
          </p>
        )}
        {recent.map((row) => {
          const name = currentPath(row).split("/").at(-1)!;
          const ext = (
            row.record.observation.format ??
            (name.includes(".") ? name.split(".").at(-1) : "") ??
            ""
          )
            .toUpperCase()
            .slice(0, 5);
          const kind = /^(PSD|KRA|PNG|JPG|AI)$/.test(ext)
            ? "art"
            : /^(XLSX|CSV)$/.test(ext)
              ? "sheet"
              : ext === "PDF"
                ? "pdf"
                : "doc";
          const open = opened.includes(row.id);
          return (
            <div key={row.id} className="fileUnit">
              <button
                className="fileLine"
                aria-expanded={open}
                onClick={() => {
                  if (
                    open &&
                    opened.length === 1 &&
                    newest[0]?.id === pinned?.[0]
                  )
                    pin(undefined);
                  else if (!pinned) pin(recent.map((r) => r.id));
                  expand(
                    open
                      ? opened.filter((i) => i !== row.id)
                      : [...opened, row.id],
                  );
                }}
              >
                <span className="format" data-kind={kind} aria-hidden="true">
                  <Icon name="doc" />
                  {ext}
                </span>
                <span className="fileInfo">
                  <b title={name}>{name}</b>
                  <small>{changeText(row)}</small>
                </span>
                <span className="pill">{origin(row)}</span>
                <time title={when(row)}>{when(row, true)}</time>
                <Icon name={open ? "down" : "arrow"} />
              </button>
              {open && <FileDetail row={row} rows={project.rows} />}
            </div>
          );
        })}
        {pinned && newest[0]?.id !== pinned[0] && (
          <button
            className="border"
            onClick={() => {
              pin(undefined);
              expand([]);
            }}
          >
            {localize("recording.showNewFileRecords")}
          </button>
        )}
      </div>
      {page !== "recent" && (
        <div className="legacy">
          <div className="fullLog">{children(page)}</div>
        </div>
      )}
    </section>
  );
}
