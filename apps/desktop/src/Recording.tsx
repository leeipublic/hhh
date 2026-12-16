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
  const [result, set] = useState<{ key: string; value: Counts | null }>();
  const [progress, update] = useState<{ key: string; checked: number }>();
  const key = JSON.stringify([id, scope, exclusions, revision]);
  useEffect(() => {
    if (!id || scope === undefined) return;
    let disposed = false;
    const timer = setTimeout(
      () => {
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
            if (!disposed) set({ key, value });
          },
          () => {
            if (!disposed) set({ key, value: null });
          },
        );
      },
      exclusions ? 420 : 80,
    );
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [id, scope, key, exclusions]);
  return {
    counts: result?.key === key ? result.value : undefined,
    checked: progress?.key === key ? progress.checked : undefined,
  };
}
function startTime(date: Date) {
  const h = date.getHours();
  return (
    (h < 12 ? "오전 " : "오후 ") +
    (h % 12 || 12) +
    "시 " +
    String(date.getMinutes()).padStart(2, "0") +
    "분"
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
    ? "기록 상태를 확인할 수 없어요"
    : prep
      ? "폴더 확인 중…"
      : stopping
        ? "중단 요청 중…"
        : running
          ? interrupted
            ? "파일 기록 중 · 앱 확인 필요"
            : apps
              ? "파일과 앱 기록 중"
              : "파일만 기록 중"
          : problem
            ? "파일 기록을 시작하지 못했어요"
            : paused
              ? "작업 기록 일시 정지됨"
              : "기록 시작 전";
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
              <small>{stale ? "마지막 확인까지" : "시작 후 경과"}</small>
              <b className="clock">{clock(p.elapsedMs)}</b>
            </div>
          )}
        </div>
        <p>
          {stale
            ? "마지막 확인 이후는 알 수 없어요. 연결되면 다시 확인해요."
            : prep
              ? "기록을 시작할 수 있는지 확인하고 있어요."
              : running
                ? (p.startedAt
                    ? startTime(new Date(p.startedAt)) + " 시작 · "
                    : "") + "이 폴더 전체에서 지원하는 파일의 저장을 확인해요."
                : paused
                  ? "이전 기록은 남아 있어요. 다시 시작하면 새 기록이 만들어져요."
                  : "폴더를 선택했어요. 기록을 시작하면 하위 폴더도 함께 확인해요."}
        </p>
        {!stale && !prep && !paused && p.scopeRevision !== undefined && (
          <div
            className={
              !counts?.candidates && counts !== undefined ? "warn" : "muted"
            }
          >
            {counts === undefined
              ? "지원 파일 확인 중…" +
                (checked ? " · " + checked.toLocaleString() + "개 확인" : "")
              : counts === null
                ? "일부 항목을 확인할 수 없어요. 폴더 권한을 확인하세요."
                : counts.candidates
                  ? "지원하는 파일 " +
                    counts.candidates.toLocaleString() +
                    "개 · " +
                    counts.formats.join(", ")
                  : "지금은 지원하는 파일이 없어요. 기록을 켜 두면 새로 저장하는 지원 파일을 기록해요."}{" "}
            <Formats />
            {!counts?.candidates && counts !== undefined && (
              <button onClick={onRefresh} className="link">
                다시 확인
              </button>
            )}
          </div>
        )}
        {available === false && <p>이 버전에서는 파일만 기록할 수 있어요.</p>}
        {running && live?.stopped && (
          <p className="notice">
            앱 기록을 멈췄어요. 다시 켜려면 작업 기록을 일시 정지한 뒤 새로
            시작하세요.
          </p>
        )}
        <div className="actions">
          {children}
          {running && apps && (
            <button className="border" onClick={onStop} disabled={!!command}>
              앱 기록만 중단
            </button>
          )}
          {!running && !prep && p.scopeRevision !== undefined && (
            <button className="border" onClick={onImport}>
              과거 작업 가져오기
            </button>
          )}
        </div>
        {running && !stale && (
          <p className="muted">
            {apps
              ? "일시 정지하면 파일과 앱 기록이 모두 멈춰요. 앱만 멈추면 파일 기록은 계속돼요."
              : "일시 정지해도 저장된 기록은 남아요."}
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
              {new Date(state.report.finished_at).toLocaleString("ko-KR")} 확인
            </small>
          )}
          <button className="link" onClick={onImport}>
            {state.running ? "진행 상황 보기" : "처리 내역 보기"}
          </button>
          {!state.running && !!state.report.new_versions && (
            <button className="link" onClick={onView}>
              작업 기록 보기
            </button>
          )}
        </div>
      )}
    </>
  );
}

function origin(row: Row) {
  const { state, source } = row.record.observation;
  if (source === "historical_import") return "과거 작업";
  if (source === "rescan") return "재검사";
  if (state === "baseline") return "처음 확인";
  return "저장 확인";
}
function when(row: Row, short = false) {
  const stamp = rowTime(row.record);
  return stamp
    ? short
      ? stamp.slice(11, 16)
      : stamp.slice(0, 16).replace("T", " ")
    : (row.record.observation.date ?? "날짜 미상");
}
function changeText(row: Row) {
  return summary(row)
    .replace(/^본문 (\d+)자/, "글자 $1자")
    .replace(/^레이어 \+(\d+)개/, "레이어 $1개 추가")
    .replace(/^레이어 -(\d+)개/, "레이어 $1개 감소");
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
        <p>저장 당시 위치 · {row.relative}</p>
      )}
      <details>
        <summary>이 파일의 기록 · {versions.length}건</summary>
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
            저장 기록 더 보기
          </button>
        )}
        <small>선택한 기록과 연결이 확인된 저장본만 보여요.</small>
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
            ? "최근 파일 변경"
            : page === "all"
              ? "전체 파일 기록"
              : "작업 통계"}{" "}
          · {page === "recent" ? recent.length : rows.length}건
        </h2>
        <div className="switches" role="group" aria-label="파일 기록 보기">
          {(["recent", "all", "stats"] as const).map((id, i) => (
            <button
              key={id}
              aria-pressed={page === id}
              onClick={() => switchPage(id)}
            >
              {["최근 기록", "전체 기록", "통계"][i]}
            </button>
          ))}
        </div>
      </div>
      {!!project.pending && (
        <p role="status" className="notice">
          작업 파일 {project.pending}개 확인·분석 중…
        </p>
      )}
      <div hidden={page !== "recent"}>
        {!rows.length && !project.pending && (
          <p className="muted">
            {path
              ? "이 위치에는 아직 기록이 없어요."
              : project.tracking
                ? "저장을 기다리고 있어요. 작업 파일을 저장하면 여기에 표시돼요."
                : "아직 파일 기록이 없어요. 예전 파일은 과거 작업 가져오기로 추가할 수 있어요."}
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
            새 파일 기록 보기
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
