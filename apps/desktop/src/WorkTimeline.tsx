// The integrated work timeline of one session: work state, saves, app
// activity where it was recorded, window tracks with their gaps and
// timelapse results on one axis. Being on screen when a file was saved
// never makes a window the author of that save: the person links it.
import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { tr } from "./i18n.js";
import { Icon } from "./Icons";
import { gapText, mediaMessage } from "./errorText";
import { currentPath, unionMs, type Row, type Session } from "./log";
import { rowTime } from "./workSummary";
import type { Panel } from "./ProjectPanel";
import type { Preview } from "./SessionApps";
import {
  clock,
  media,
  windowLabel,
  windowSuffix,
  span,
  type Layout,
  type Marker,
  type Page,
  type Range,
  type Source,
  type Track,
} from "./media";
import {
  around,
  candidatesOf,
  coveredMs,
  covering,
  entries,
  included,
  merge,
  nearby,
  nextScene,
  place,
  point,
  sequence,
  step,
  union,
  withRows,
  type Entry,
} from "./timeline";
import { DeleteMedia, Timelapse, layoutText } from "./Timelapse";
import { usePlayback } from "./usePlayback";
import "./timeline.css";

type Selection = { at: number; row?: number; event?: string };
type TimelineEntry =
  | Entry
  | { kind: "part"; index: number; at: number; part: Session["parts"][number] };
const eventId = (item: TimelineEntry) =>
  item.kind === "save"
    ? "save-" + item.marker.row
    : item.kind === "part"
      ? "part-" + item.index
      : [item.kind, item.track.id, item.at].join("-");

const kindText = () => ({
  running: tr("작업", "Work"),
  manual: tr("일시정지", "Paused"),
  auto: tr("자동 일시정지", "Auto-pause"),
  gap: tr("확인 불가", "Unknown"),
});

const name = (r?: Row) =>
  r ? currentPath(r).split("/").at(-1)! : tr("저장", "Save");

const rowAt = (r: Row) =>
  Date.parse(
    (rowTime(r.record) ?? r.record.observation.date ?? "").replace(
      /\.(\d{3})\d+/,
      ".$1",
    ),
  );

/** How far apart two instants are, as "3분 4초 전" style text. */
function distance(ms: number, before: boolean) {
  const text = span(ms);
  return before
    ? tr(`${text} 전`, `${text} before`)
    : tr(`${text} 후`, `${text} after`);
}

export function WorkTimeline({
  panel,
  s,
  rows,
  open,
  returnSave,
  change,
  go,
}: {
  panel: Panel;
  s: Session;
  open: boolean;
  change: (row: Row) => ReactNode;
  returnSave?: { row: number; filter: "save" | "all" };
  /** The session's saves, as the detail screen already lists them. */
  rows: Row[];
  go: (row: number) => void;
}) {
  const [filter, setFilter] = useState<"all" | "save" | "recording">(
    returnSave?.filter ?? "all",
  );
  const events = useRef<HTMLOListElement>(null);
  const lanes = useRef<HTMLDivElement>(null);
  const [page, setPage] = useState<Page>();
  const [problem, fail] = useState<string>();
  const [loading, load] = useState(false);
  const [zoomed, zoom] = useState<Range>();
  const [chosen, select] = useState<Selection | undefined>(() => {
    const row = rows.find((r) => r.id === returnSave?.row);
    return row && Number.isFinite(rowAt(row))
      ? { at: rowAt(row), row: row.id }
      : undefined;
  });
  const [view, setView] = useState<Layout>("split");
  const [single, pickTrack] = useState<string>();

  const [apps, setApps] = useState<Range[]>([]);
  const [reloads, reload] = useState(0);

  const pages = useRef(sequence());
  const whole = { start: s.parts[0].at, end: s.parts.at(-1)!.to };
  const axis = zoomed ?? whole;
  // Load the first page when opened and after every change.
  useEffect(() => {
    if (!open) {
      pages.current.next();

      return;
    }
    const n = pages.current.next();
    load(true);
    media("timeline_page", { project: s.project, session: s.id, limit: 200 })
      .then(
        (v) => {
          if (!pages.current.current(n)) return;
          fail(undefined);
          setPage(
            v && Array.isArray(v.markers) ? merge(undefined, v) : undefined,
          );
        },
        (code) => pages.current.current(n) && fail(String(code)),
      )
      .finally(() => pages.current.current(n) && load(false));
  }, [open, s.id, s.rows.length, reloads]);
  // App activity only where the person agreed to app recording.
  useEffect(() => {
    if (!open || !s.captures.length) return;
    let alive = true;
    Promise.all(
      s.captures.map((id) =>
        invoke<Preview>("preview_session_apps", {
          project: s.project,
          sessionId: id,
        }).then(
          (v) =>
            v.payload.apps.flatMap((a) =>
              a.foreground.map(([from, to]) => ({
                start: (v.startedAt ?? 0) + from,
                end: (v.startedAt ?? 0) + to,
              })),
            ),
          () => [] as Range[],
        ),
      ),
    ).then((parts) => alive && setApps(union(parts.flat())));
    return () => {
      alive = false;
    };
  }, [open, s.id, s.captures.join()]);
  const byRow = useMemo(() => new Map(rows.map((r) => [r.id, r])), [rows]);
  const markers = useMemo(
    () =>
      withRows(
        page?.markers ?? [],
        rows.map((r) => ({
          row: r.id,
          at: rowAt(r),
          source: r.record.observation.source as Source,
        })),
      ),
    [page, rows],
  );
  const tracks = page?.tracks ?? [];
  const timelapseTools = useRef<HTMLDetailsElement>(null);
  const focusTools = useRef(
    panel.view.screen === "result" && panel.view.timelapse,
  );
  useLayoutEffect(() => {
    const tools = timelapseTools.current;
    if (open && focusTools.current && tools) {
      focusTools.current = false;
      tools.open = true;
      tools.querySelector("summary")?.focus();
      tools.scrollIntoView({ block: "nearest" });
    }
  }, [open, tracks.length]);
  // The state poll re-renders this panel; measure footage once per page.
  const covered = useMemo(() => coveredMs(page?.tracks ?? []), [page]);
  const renders = page?.renders ?? [];
  const ready = renders.filter((r) => r.state === "ready" && r.frames?.length);
  const shown = useMemo(
    () =>
      view === "single"
        ? tracks.filter((t) => t.id === (single ?? tracks[0]?.id))
        : tracks,
    [view, tracks, single],
  );
  const alias = (id?: string | null) =>
    windowLabel(tracks.find((t) => t.id === id));
  const current =
    chosen?.row != null ? markers.findIndex((m) => m.row === chosen.row) : -1;
  const marker = current >= 0 ? markers[current] : undefined;
  const savedRow = marker && byRow.get(marker.row);
  const visibleFilter =
    tracks.length || filter !== "recording" ? filter : "all";
  const list = useMemo(() => {
    const items: TimelineEntry[] = entries(markers, page?.tracks ?? []);
    s.parts.forEach((part, index) =>
      items.push({ kind: "part", index, at: part.at, part }),
    );
    return items
      .filter(
        (e) =>
          e.at >= axis.start &&
          e.at <= axis.end &&
          (visibleFilter === "all" ||
            (visibleFilter === "save"
              ? e.kind === "save"
              : e.kind !== "save" && e.kind !== "part")),
      )
      .sort((a, b) => a.at - b.at);
  }, [markers, page, s.parts, axis.start, axis.end, visibleFilter]);
  // Follow the selection inside the list only. Never scroll the app body.
  useLayoutEffect(() => {
    const el = events.current;
    const active = el?.querySelector<HTMLElement>('[aria-current="true"]');
    if (!el || !active) return;
    const item = active.getBoundingClientRect(),
      bounds = el.getBoundingClientRect();
    if (item.top < bounds.top) el.scrollTop += item.top - bounds.top;
    else if (item.bottom > bounds.bottom)
      el.scrollTop += item.bottom - bounds.bottom;
  }, [chosen, visibleFilter, open, axis.start, axis.end, page]);
  const result =
    view === "single" ? undefined : ready.findLast((r) => r.layout === view);
  const resultTimes = useMemo(() => included(result?.frames ?? []), [result]);
  const at = chosen?.at;
  const linked = current >= 0 ? markers[current].linked : undefined;
  const windows = useMemo(
    () => (at == null ? [] : covering(shown, at)),
    [at, shown],
  );
  const source = windows.find((t) => t.id === linked) ?? windows[0];
  const useResult =
    at != null &&
    result &&
    resultTimes.some((r) => r.start <= at && at < r.end);
  const target = useResult
    ? { render: result.job }
    : source
      ? { track: source.id }
      : undefined;
  const player = usePlayback(open ? chosen : undefined, target);
  const cursor = player.status?.at ?? at;
  const playing = player.status?.state === "playing";
  const next = useMemo(() => nextScene(shown, at ?? -Infinity), [shown, at]);
  const label = useResult
    ? tr("타임랩스", "Timelapse") + " · " + layoutText(result.layout)
    : source && windowLabel(source);
  const viewer = useRef<HTMLDivElement>(null);
  function seekTo(at: number, row?: number, event?: string, fromList = false) {
    if (zoomed && (at < axis.start || at > axis.end))
      zoom(around(at, whole, axis.end - axis.start));
    if (row != null && filter === "recording") setFilter("all");
    select({ at, row, event });
    if (!fromList && !viewer.current?.contains(document.activeElement))
      viewer.current?.scrollIntoView({ block: "nearest" });
  }
  const move = (dir: 1 | -1) => {
    const i = step(markers, current >= 0 ? current : undefined, dir);
    if (i != null) seekTo(markers[i].at, markers[i].row);
  };
  async function link(m: Marker, track: string | null) {
    try {
      await media("timeline_link", {
        project: s.project,
        session: s.id,
        row: m.row,
        track,
        revision: m.revision,
      });
      fail(undefined);
    } catch (code) {
      fail(String(code));
    }
    reload((n) => n + 1);
  }
  // Paging waits for a reload in flight: its newer page would otherwise be
  // dropped and the next page merged into the old one.
  async function more() {
    if (!page?.next || loading) return;
    const n = pages.current.next();
    try {
      const v = await media("timeline_page", {
        project: s.project,
        session: s.id,
        cursor: page.next,
        limit: 200,
      });
      if (pages.current.current(n)) setPage((prev) => merge(prev, v));
    } catch (code) {
      if (pages.current.current(n)) fail(String(code));
    }
  }
  const latest = ready.at(-1);
  // A long result has tens of thousands of frames; sort them once per page.
  const kept = useMemo(
    () => (latest?.frames ? included(latest.frames) : []),
    [latest],
  );
  const near =
    chosen && chosen.row == null ? nearby(markers, chosen.at) : undefined;
  const inRender =
    latest && chosen
      ? kept.some((r) => r.start <= chosen.at && chosen.at < r.end)
      : true;
  const describe = (e: TimelineEntry) =>
    e.kind === "part"
      ? kindText()[e.part.kind] + " · " + span(e.part.to - e.part.at)
      : e.kind === "save"
        ? name(byRow.get(e.marker.row))
        : e.kind === "gap"
          ? windowLabel(e.track) +
            " · " +
            tr("공백", "gap") +
            " " +
            span(e.end - e.at) +
            " · " +
            gapText(e.reason)
          : windowLabel(e.track) +
            " · " +
            (e.kind === "start"
              ? tr("녹화 시작", "recording starts")
              : tr("녹화 끝", "recording ends"));
  return (
    <section
      className="workTimeline"
      hidden={!open}
      aria-label={tr("작업 타임라인", "Work timeline")}
    >
      {open && (
        <div className="timelineBody">
          {!!tracks.length && (
            <div className="timeStats">
              <span>
                {tr("작업 시간 ", "Work time ")}
                {span(unionMs([s]))}
              </span>
              <span>
                {tr("창 녹화 ", "Window footage ")}
                {span(covered)}
              </span>
            </div>
          )}
          {loading && !page && (
            <small role="status">{tr("불러오는 중…", "Loading…")}</small>
          )}
          {problem && (
            <div role="alert">
              {mediaMessage(problem)}{" "}
              <button onClick={() => reload((n) => n + 1)}>
                {tr("다시 시도", "Retry")}
              </button>
            </div>
          )}
          {!!tracks.length && (
            <div
              className="inlineRecording"
              ref={viewer}
              role="group"
              aria-label={tr("녹화 보기", "Recording viewer")}
            >
              <div className="recordingSurface" ref={player.surface}>
                {!target && (
                  <>
                    <span>
                      {chosen
                        ? tr(
                            "이 시각에는 녹화가 없어요.",
                            "No recording at this time.",
                          )
                        : tr(
                            "저장 표시를 선택해 그 순간을 확인하세요.",
                            "Select a save marker to see that moment.",
                          )}
                    </span>
                    {next != null && (
                      <button onClick={() => seekTo(next)}>
                        <Icon name="play" />
                        {chosen
                          ? tr("다음 장면 보기", "View next scene")
                          : tr("첫 장면 보기", "View first scene")}
                      </button>
                    )}
                  </>
                )}
                {player.status?.state === "loading" && (
                  <span role="status">
                    {tr("장면을 불러오는 중…", "Loading scene…")}
                  </span>
                )}
                {player.status?.state === "error" && (
                  <>
                    <span role="alert">
                      {tr(
                        "녹화를 열지 못했어요.",
                        "Could not open the recording.",
                      )}
                    </span>
                    <button onClick={player.retry}>
                      {tr("다시 시도", "Retry")}
                    </button>
                  </>
                )}
              </div>
              <div className="transport">
                <button
                  disabled={
                    !["paused", "playing"].includes(player.status?.state ?? "")
                  }
                  onClick={player.toggle}
                  aria-label={
                    playing
                      ? tr("녹화 일시정지", "Pause recording playback")
                      : tr("녹화 재생", "Play recording")
                  }
                >
                  <Icon name={playing ? "pause" : "play"} />
                </button>
                {label && <span>{label}</span>}
                {tracks.length > 0 && (
                  <label className="position">
                    {tr("재생 위치", "Playback position")}
                    <input
                      type="range"
                      aria-label={tr("재생 위치", "Playback position")}
                      aria-valuetext={clock(
                        Math.max(
                          axis.start,
                          Math.min(cursor ?? axis.start, axis.end),
                        ),
                      )}
                      min={axis.start}
                      max={axis.end}
                      step={1000}
                      value={Math.min(
                        axis.end,
                        Math.max(axis.start, cursor ?? axis.start),
                      )}
                      onChange={(e) => seekTo(+e.target.value)}
                    />
                    <small>{clock(cursor ?? axis.start)}</small>
                  </label>
                )}
              </div>
            </div>
          )}
          <div className="timelineTools">
            <div
              role="group"
              aria-label={tr("확대", "Zoom")}
              className="choices"
            >
              <button aria-pressed={!zoomed} onClick={() => zoom(undefined)}>
                {tr("전체", "Full range")}
              </button>
              <button
                aria-pressed={!!zoomed}
                disabled={!chosen}
                onClick={() =>
                  chosen &&
                  zoom(
                    around(
                      chosen.at,
                      whole,
                      Math.max(300000, (whole.end - whole.start) / 10),
                    ),
                  )
                }
              >
                {tr("선택 구간 확대", "Zoom to selection")}
              </button>
            </div>
            <div
              role="group"
              aria-label={tr("저장 이동", "Move between saves")}
              className="choices"
            >
              <button disabled={!markers.length} onClick={() => move(-1)}>
                {tr("이전 저장", "Previous save")}
              </button>
              <button disabled={!markers.length} onClick={() => move(1)}>
                {tr("다음 저장", "Next save")}
              </button>
            </div>
            {!!tracks.length && (
              <div
                role="group"
                aria-label={tr("보기", "View")}
                className="choices"
              >
                {(["single", "split", "active"] as Layout[]).map((v) => (
                  <button
                    key={v}
                    aria-pressed={view === v}
                    disabled={
                      v === "active" &&
                      !ready.some((r) => r.layout === "active")
                    }
                    onClick={() => setView(v)}
                  >
                    {layoutText(v)}
                  </button>
                ))}
                {view === "single" && tracks.length > 1 && (
                  <select
                    aria-label={tr("볼 창", "Window to show")}
                    value={single ?? tracks[0].id}
                    onChange={(e) => pickTrack(e.target.value)}
                  >
                    {tracks.map((t) => (
                      <option key={t.id} value={t.id}>
                        {windowLabel(t)}
                      </option>
                    ))}
                  </select>
                )}
              </div>
            )}
          </div>
          <div
            className="lanesFrame"
            ref={lanes}
            role="group"
            tabIndex={0}
            aria-label={tr(
              "작업 타임라인. 왼쪽·오른쪽 화살표로 저장 사이를 이동해요.",
              "Work timeline. Use the left and right arrows to move between saves.",
            )}
            onKeyDown={(e) => {
              if (e.key === " " && e.target === e.currentTarget && target) {
                e.preventDefault();
                player.toggle();
              } else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
                e.preventDefault();
                move(e.key === "ArrowRight" ? 1 : -1);
              } else if (e.key === "Home" || e.key === "End") {
                e.preventDefault();
                const m = e.key === "Home" ? markers[0] : markers.at(-1);
                if (m) seekTo(m.at, m.row);
              } else if (e.key === "Escape" && (chosen || zoomed)) {
                // Consumed here, so the detail screen stays open.
                e.preventDefault();
                select(undefined);
                zoom(undefined);
              }
            }}
          >
            <div className="lanes" aria-hidden="true">
              <div className="axisTimes">
                <span>{clock(axis.start)}</span>
                <span>{clock(axis.start + (axis.end - axis.start) / 2)}</span>
                <span>{clock(axis.end)}</span>
              </div>
              <Lane label={tr("작업 상태", "Work state")}>
                {s.parts.map((p, i) => {
                  const at = place({ start: p.at, end: p.to }, axis);
                  return (
                    at && (
                      <i
                        key={i}
                        data-kind={p.kind}
                        title={kindText()[p.kind]}
                        style={{ left: at.left + "%", width: at.width + "%" }}
                      />
                    )
                  );
                })}
              </Lane>
              <Lane label={tr("저장", "Saves")}>
                {markers.map((m) => {
                  const at = point(m.at, axis);
                  return (
                    at != null && (
                      <button
                        key={m.row}
                        tabIndex={-1}
                        className="diamond"
                        title={clock(m.at) + " · " + name(byRow.get(m.row))}
                        aria-current={chosen?.row === m.row}
                        style={{ left: at + "%" }}
                        onClick={() => seekTo(m.at, m.row)}
                      >
                        <i />
                      </button>
                    )
                  );
                })}
              </Lane>
              {!!apps.length && (
                <Lane label={tr("실행 앱", "Apps")}>
                  {apps.map((r, i) => {
                    const at = place(r, axis);
                    return (
                      at && (
                        <i
                          key={i}
                          className="appSpan"
                          style={{
                            left: at.left + "%",
                            width: at.width + "%",
                          }}
                        />
                      )
                    );
                  })}
                </Lane>
              )}
              {shown.map((t) => (
                <Lane
                  key={t.id}
                  label={t.appDisplayName || windowLabel(t)}
                  index={t.appIndex}
                >
                  {t.spans.map((r, i) => {
                    const at = place(r, axis);
                    return (
                      at && (
                        <button
                          key={i}
                          tabIndex={-1}
                          className="footage"
                          style={{
                            left: at.left + "%",
                            width: at.width + "%",
                          }}
                          onClick={(e) => {
                            const box =
                              e.currentTarget.parentElement!.getBoundingClientRect();
                            const x =
                              (e.clientX - box.left) / Math.max(1, box.width);
                            seekTo(
                              Math.round(
                                axis.start + x * (axis.end - axis.start),
                              ),
                            );
                          }}
                        />
                      )
                    );
                  })}
                  {t.gaps.map((g, i) => {
                    const at = place(g, axis);
                    return (
                      at && (
                        <i
                          key={"g" + i}
                          className="gap"
                          title={gapText(g.reason)}
                          style={{
                            left: at.left + "%",
                            width: at.width + "%",
                          }}
                        />
                      )
                    );
                  })}
                </Lane>
              ))}
              {latest && (
                <Lane label={tr("타임랩스", "Timelapse")}>
                  {kept.map((r, i) => {
                    const at = place(r, axis);
                    return (
                      at && (
                        <i
                          key={i}
                          className="kept"
                          style={{
                            left: at.left + "%",
                            width: Math.max(0.4, at.width) + "%",
                          }}
                        >
                          ★
                        </i>
                      )
                    );
                  })}
                </Lane>
              )}
              {cursor != null && point(cursor, axis) != null && (
                // The rails start after the 88px names and an 8px gap.
                <span
                  className="cursor"
                  style={{
                    left: `calc(96px + (100% - 96px) * ${point(cursor, axis)! / 100})`,
                  }}
                />
              )}
            </div>
            <p className="lanesStatus" aria-live="polite">
              {chosen
                ? (marker ? name(byRow.get(marker.row)) + " · " : "") +
                  clock(chosen.at)
                : tr(
                    "저장 표시나 아래 목록을 선택하세요.",
                    "Choose a save marker or an event below.",
                  )}
            </p>
          </div>
          <div className="timelineReview">
            <div className="eventColumn">
              <div className="eventHeader">
                <h3>{tr("시간순 목록", "Events")}</h3>
                <select
                  aria-label={tr("기록 종류", "Event type")}
                  value={visibleFilter}
                  onChange={(e) => {
                    setFilter(e.currentTarget.value as typeof filter);
                    if (events.current) events.current.scrollTop = 0;
                  }}
                >
                  <option value="all">{tr("모두 보기", "All events")}</option>
                  <option value="save">{tr("저장만", "Saves only")}</option>
                  {!!tracks.length && (
                    <option value="recording">
                      {tr("창 녹화만", "Window recordings")}
                    </option>
                  )}
                </select>
              </div>
              <ol
                className="timeList"
                ref={events}
                aria-label={tr("시간순 목록", "Time list")}
              >
                {list.map((e) => (
                  <li
                    key={eventId(e)}
                    data-kind={e.kind === "part" ? e.part.kind : e.kind}
                    aria-current={
                      e.kind === "save"
                        ? chosen?.row === e.marker.row
                        : chosen?.event === eventId(e)
                    }
                  >
                    <time dateTime={new Date(e.at).toISOString()}>
                      {clock(e.at)}
                    </time>{" "}
                    <button
                      onClick={() =>
                        e.kind === "save"
                          ? seekTo(e.at, e.marker.row, undefined, true)
                          : seekTo(e.at, undefined, eventId(e), true)
                      }
                    >
                      {describe(e)}
                    </button>
                  </li>
                ))}
                {!list.length && (
                  <li>
                    {tr(
                      "이 구간에 해당하는 기록이 없어요.",
                      "No matching events in this range.",
                    )}
                  </li>
                )}
              </ol>
              {page?.next && (
                <button disabled={loading} onClick={more}>
                  {tr("이전 기록 더 보기", "Load earlier records")}
                </button>
              )}
            </div>
            <div className="inspector">
              {!chosen && (
                <div className="momentEmpty">
                  <Icon name="history" />
                  <strong>{tr("기록을 선택하세요", "Select an event")}</strong>
                  <small>
                    {tr(
                      "저장한 파일과 같은 시각의 활동을 확인할 수 있어요.",
                      "See the saved file and activity at that time.",
                    )}
                  </small>
                </div>
              )}
              {chosen && (
                <div
                  className="timelineMoment"
                  role="region"
                  aria-label={tr("선택한 시각", "Selected moment")}
                >
                  <div className="spread">
                    <strong>{clock(chosen.at)}</strong>
                    {target && (
                      <button
                        onClick={() => {
                          viewer.current?.scrollIntoView({ block: "start" });
                          viewer.current
                            ?.querySelector<HTMLInputElement>("input")
                            ?.focus({ preventScroll: true });
                        }}
                      >
                        {tr("장면 보기", "View scene")}
                      </button>
                    )}
                    <button
                      className="clearMoment"
                      aria-label={tr("시각 선택 해제", "Clear selection")}
                      onClick={() => {
                        select(undefined);

                        lanes.current?.focus({ preventScroll: true });
                      }}
                    >
                      <Icon name="close" />
                    </button>
                  </div>
                  {marker ? (
                    <SaveLinks
                      marker={marker}
                      filter={visibleFilter === "save" ? "save" : "all"}
                      file={name(savedRow)}
                      change={savedRow && change(savedRow)}
                      tracks={tracks}
                      alias={alias}
                      link={link}
                      open={() => go(marker.row)}
                      // A save the loaded pages lack has no candidates or
                      // revision yet: its page has to load first.
                      more={
                        page?.next &&
                        !page.markers.some((m) => m.row === marker.row)
                          ? more
                          : undefined
                      }
                      loading={loading}
                    />
                  ) : (
                    <>
                      {chosen.event?.startsWith("part-") && (
                        <strong>
                          {
                            kindText()[
                              s.parts[Number(chosen.event.slice(5))]?.kind ??
                                "gap"
                            ]
                          }
                        </strong>
                      )}
                      {tracks.length > 0 && (
                        <small>
                          {covering(tracks, chosen.at)
                            .map(windowLabel)
                            .join(", ") ||
                            tr(
                              "이 시각에 녹화된 창이 없어요.",
                              "No window was recorded at this time.",
                            )}
                        </small>
                      )}
                      {!covering(tracks, chosen.at).length &&
                        nextScene(tracks, chosen.at) != null && (
                          <button
                            onClick={() =>
                              seekTo(nextScene(tracks, chosen.at)!)
                            }
                          >
                            {tr("다음 장면", "Next scene")}
                          </button>
                        )}
                      {near && (
                        <ul className="plain">
                          {near.near.map((m) => (
                            <li key={m.row}>
                              <button onClick={() => seekTo(m.at, m.row)}>
                                ◆ {name(byRow.get(m.row))} · {clock(m.at)}
                              </button>
                            </li>
                          ))}
                          {!near.near.length && near.before && (
                            <li>
                              <button
                                onClick={() =>
                                  seekTo(
                                    near.before!.marker.at,
                                    near.before!.marker.row,
                                  )
                                }
                              >
                                {tr("이전 저장", "Previous save")} ·{" "}
                                {name(byRow.get(near.before.marker.row))} ·{" "}
                                {distance(near.before.ms, true)}
                              </button>
                            </li>
                          )}
                          {!near.near.length && near.after && (
                            <li>
                              <button
                                onClick={() =>
                                  seekTo(
                                    near.after!.marker.at,
                                    near.after!.marker.row,
                                  )
                                }
                              >
                                {tr("다음 저장", "Next save")} ·{" "}
                                {name(byRow.get(near.after.marker.row))} ·{" "}
                                {distance(near.after.ms, false)}
                              </button>
                            </li>
                          )}
                          {!near.near.length && !near.before && !near.after && (
                            <li>
                              {tr(
                                "이 세션에 확인된 저장이 없어요.",
                                "No confirmed saves in this session.",
                              )}
                            </li>
                          )}
                        </ul>
                      )}
                    </>
                  )}
                  {!inRender && (
                    <small>
                      {tr(
                        "타임랩스에 포함되지 않음",
                        "Not included in timelapse",
                      )}
                    </small>
                  )}
                </div>
              )}
            </div>
          </div>
          {!!tracks.length && (
            <details className="mediaTools" ref={timelapseTools}>
              <summary>
                <Icon name="arrow" />
                {tr("타임랩스", "Timelapse")}
                <small>{tr("만들기 및 내보내기", "Create and export")}</small>
              </summary>
              <Timelapse
                panel={panel}
                project={s.project}
                session={s.id}
                tracks={tracks}
                renders={renders}
                at={chosen?.at}
                zoom={zoomed}
                changed={() => reload((n) => n + 1)}
                seek={(at) => seekTo(at)}
              />
            </details>
          )}
          {!!tracks.length && (
            <details className="mediaTools">
              <summary>
                <Icon name="arrow" />
                {tr("창 녹화 관리", "Manage recordings")}
                <small>
                  {tr("녹화 길이 및 삭제", "Duration and deletion")}
                </small>
              </summary>
              <ul className="plain trackDelete">
                {tracks.map((t) => (
                  <li key={t.id}>
                    {windowLabel(t)} ·{" "}
                    {span(t.spans.reduce((n, r) => n + r.end - r.start, 0))}{" "}
                    <DeleteMedia
                      project={s.project}
                      target={{ track: t.id }}
                      label={tr(
                        `${windowLabel(t)} 녹화 삭제`,
                        `Delete ${windowLabel(t)} recording`,
                      )}
                      changed={() => reload((n) => n + 1)}
                    />
                  </li>
                ))}
              </ul>
            </details>
          )}
        </div>
      )}
    </section>
  );
}

function Lane({
  label,
  index,
  children,
}: {
  label: string;
  index?: number;
  children: ReactNode;
}) {
  const suffix = windowSuffix(label, index);
  return (
    <div className="lane">
      <span className="laneName" title={label + suffix}>
        <span>{label}</span>
        {suffix}
      </span>
      <div className="laneRail">{children}</div>
    </div>
  );
}

/** Save → window: the person's link first, then the windows recording at
 * that moment as candidates. */
function SaveLinks({
  marker,
  change,
  filter,
  file,
  tracks,
  alias,
  link,
  open,
  more,
  loading,
}: {
  marker: Marker;
  change: ReactNode;
  filter: "save" | "all";
  file: string;
  tracks: Track[];
  alias: (id?: string | null) => string;
  link: (m: Marker, track: string | null) => void;
  open: () => void;
  /** Loads the next page, when this save is not on a loaded one. */
  more?: () => void;
  loading: boolean;
}) {
  // Keep the focused button at the same child position while tracks load.
  const header = (
    <span>
      ◆ {file}{" "}
      <button
        data-return-key={"timeline-" + filter + "-" + marker.row}
        onClick={(e) => {
          e.currentTarget.focus({ preventScroll: true });
          open();
        }}
      >
        {tr("파일 보기", "View file")} <Icon name="arrow" />
      </button>
    </span>
  );
  if (!tracks.length && !marker.linked)
    return (
      <div className="saveLinks">
        {header}
        {change}
      </div>
    );
  if (more)
    return (
      <div className="saveLinks">
        {header}
        {change}
        <small>
          {tr(
            "이 저장의 창 연결은 아직 불러오지 않았어요.",
            "This save’s window links haven’t loaded yet.",
          )}
        </small>
        <button disabled={loading} onClick={more}>
          {tr("이전 기록 더 보기", "Load earlier records")}
        </button>
      </div>
    );
  const candidates = candidatesOf(marker).filter((id) => id !== marker.linked);
  const manual = marker.source !== "local_snapshot";
  const others = manual ? tracks.filter((t) => t.id !== marker.linked) : [];
  return (
    <div className="saveLinks">
      {header}
      {change}
      {marker.linked && (
        <p>
          {tr("직접 연결한 창", "Linked by you")}: <b>{alias(marker.linked)}</b>{" "}
          <button
            aria-label={tr(
              `${alias(marker.linked)} 연결 해제`,
              `Unlink ${alias(marker.linked)}`,
            )}
            onClick={() => link(marker, null)}
          >
            {tr("연결 해제", "Unlink")}
          </button>
        </p>
      )}
      {!!candidates.length && (
        <>
          <small>
            {tr(
              "같은 시각에 녹화 중이던 창이에요. 이 창에서 저장했다는 뜻은 아니에요.",
              "These windows were recording at the same moment. That doesn’t mean the save was made in them.",
            )}
          </small>
          <ul className="plain">
            {candidates.map((id) => (
              <li key={id}>
                {alias(id)}{" "}
                <button
                  aria-label={tr(`${alias(id)} 연결`, `Link ${alias(id)}`)}
                  onClick={() => link(marker, id)}
                >
                  {tr("연결", "Link")}
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
      {manual && (
        <small>
          {tr(
            "이 저장은 처음 관측한 시각이 없어 직접 연결만 할 수 있어요.",
            "This save has no first-observed time, so it can only be linked by hand.",
          )}
        </small>
      )}
      {manual && !!others.length && (
        <ul className="plain">
          {others.map((t) => (
            <li key={t.id}>
              {windowLabel(t)}{" "}
              <button
                aria-label={tr(
                  `${windowLabel(t)} 연결`,
                  `Link ${windowLabel(t)}`,
                )}
                onClick={() => link(marker, t.id)}
              >
                {tr("연결", "Link")}
              </button>
            </li>
          ))}
        </ul>
      )}
      {!marker.linked && !candidates.length && !manual && (
        <small>
          {tr(
            "이 시각에 녹화 중이던 창이 없어요.",
            "No window was recording at this moment.",
          )}
        </small>
      )}
    </div>
  );
}
