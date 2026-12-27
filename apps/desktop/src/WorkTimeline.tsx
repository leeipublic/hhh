// The integrated work timeline of one session: work state, saves, app
// activity where it was recorded, window tracks with their gaps and
// timelapse results on one axis. Being on screen when a file was saved
// never makes a window the author of that save: the person links it.
import { t as localize } from "./i18n.js";
import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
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
  running: localize("workTimeline.work"),
  manual: localize("workTimeline.paused"),
  auto: localize("workTimeline.autoPause"),
  gap: localize("workTimeline.unknown"),
});

const name = (r?: Row) =>
  r ? currentPath(r).split("/").at(-1)! : localize("workTimeline.save");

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
    ? localize("workTimeline.textBefore", { text: String(text) })
    : localize("workTimeline.textAfter", { text: String(text) });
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
  const next = useMemo(
    () => nextScene(shown, at ?? -Infinity, resultTimes),
    [shown, at, resultTimes],
  );
  const label = useResult
    ? localize("workTimeline.timelapse") + " · " + layoutText(result.layout)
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
            localize("workTimeline.gap") +
            " " +
            span(e.end - e.at) +
            " · " +
            gapText(e.reason)
          : windowLabel(e.track) +
            " · " +
            (e.kind === "start"
              ? localize("workTimeline.recordingStarts")
              : localize("workTimeline.recordingEnds"));
  return (
    <section
      className="workTimeline"
      hidden={!open}
      aria-label={localize("workTimeline.workTimeline")}
    >
      {open && (
        <div className="timelineBody">
          {!!tracks.length && (
            <div className="timeStats">
              <span>
                {localize("workTimeline.workTime")}
                {span(unionMs([s]))}
              </span>
              <span>
                {localize("workTimeline.windowFootage")}
                {span(covered)}
              </span>
            </div>
          )}
          {loading && !page && (
            <small role="status">{localize("workTimeline.loading")}</small>
          )}
          {problem && (
            <div role="alert">
              {mediaMessage(problem)}{" "}
              <button onClick={() => reload((n) => n + 1)}>
                {localize("workTimeline.retry")}
              </button>
            </div>
          )}
          {!!tracks.length && (
            <div
              className="inlineRecording"
              ref={viewer}
              role="group"
              aria-label={localize("workTimeline.recordingViewer")}
            >
              <div className="recordingSurface" ref={player.surface}>
                {!target && (
                  <>
                    <span>
                      {chosen
                        ? localize("workTimeline.noRecordingAtThisTime")
                        : localize("workTimeline.selectASaveMarkerToSeeThat")}
                    </span>
                    {next != null && (
                      <button onClick={() => seekTo(next)}>
                        <Icon name="play" />
                        {chosen
                          ? localize("workTimeline.viewNextScene")
                          : localize("workTimeline.viewFirstScene")}
                      </button>
                    )}
                  </>
                )}
                {player.status?.state === "loading" && (
                  <span role="status">
                    {localize("workTimeline.loadingScene")}
                  </span>
                )}
                {player.status?.state === "error" && (
                  <>
                    <span role="alert">
                      {localize("workTimeline.couldNotOpenTheRecording")}
                    </span>
                    <button onClick={player.retry}>
                      {localize("workTimeline.retry")}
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
                      ? localize("workTimeline.pauseRecordingPlayback")
                      : localize("workTimeline.playRecording")
                  }
                >
                  <Icon name={playing ? "pause" : "play"} />
                </button>
                {label && <span>{label}</span>}
                {tracks.length > 0 && (
                  <label className="position">
                    {localize("workTimeline.playbackPosition")}
                    <input
                      type="range"
                      aria-label={localize("workTimeline.playbackPosition")}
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
              aria-label={localize("workTimeline.zoom")}
              className="choices"
            >
              <button aria-pressed={!zoomed} onClick={() => zoom(undefined)}>
                {localize("workTimeline.fullRange")}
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
                {localize("workTimeline.zoomToSelection")}
              </button>
            </div>
            <div
              role="group"
              aria-label={localize("workTimeline.moveBetweenSaves")}
              className="choices"
            >
              <button disabled={!markers.length} onClick={() => move(-1)}>
                {localize("workTimeline.previousSave")}
              </button>
              <button disabled={!markers.length} onClick={() => move(1)}>
                {localize("workTimeline.nextSave")}
              </button>
            </div>
            {!!tracks.length && (
              <div
                role="group"
                aria-label={localize("workTimeline.view")}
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
                    aria-label={localize("workTimeline.windowToShow")}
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
            aria-label={localize("workTimeline.workTimelineUseTheLeftAndRight")}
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
              <Lane label={localize("workTimeline.workState")}>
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
              <Lane label={localize("workTimeline.saves")}>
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
                <Lane label={localize("workTimeline.apps")}>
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
                <Lane label={localize("workTimeline.timelapse")}>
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
                : localize("workTimeline.chooseASaveMarkerOrAnEvent")}
            </p>
          </div>
          <div className="timelineReview">
            <div className="eventColumn">
              <div className="eventHeader">
                <h3>{localize("workTimeline.events")}</h3>
                <select
                  aria-label={localize("workTimeline.eventType")}
                  value={visibleFilter}
                  onChange={(e) => {
                    setFilter(e.currentTarget.value as typeof filter);
                    if (events.current) events.current.scrollTop = 0;
                  }}
                >
                  <option value="all">
                    {localize("workTimeline.allEvents")}
                  </option>
                  <option value="save">
                    {localize("workTimeline.savesOnly")}
                  </option>
                  {!!tracks.length && (
                    <option value="recording">
                      {localize("workTimeline.windowRecordings")}
                    </option>
                  )}
                </select>
              </div>
              <ol
                className="timeList"
                ref={events}
                aria-label={localize("workTimeline.timeList")}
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
                    {localize("workTimeline.noMatchingEventsInThisRange")}
                  </li>
                )}
              </ol>
              {page?.next && (
                <button disabled={loading} onClick={more}>
                  {localize("workTimeline.loadEarlierRecords")}
                </button>
              )}
            </div>
            <div className="inspector">
              {!chosen && (
                <div className="momentEmpty">
                  <Icon name="history" />
                  <strong>{localize("workTimeline.selectAnEvent")}</strong>
                  <small>
                    {localize("workTimeline.seeTheSavedFileAndActivityAt")}
                  </small>
                </div>
              )}
              {chosen && (
                <div
                  className="timelineMoment"
                  role="region"
                  aria-label={localize("workTimeline.selectedMoment")}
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
                        {localize("workTimeline.viewScene")}
                      </button>
                    )}
                    <button
                      className="clearMoment"
                      aria-label={localize("workTimeline.clearSelection")}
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
                            localize(
                              "workTimeline.noWindowWasRecordedAtThisTime",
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
                            {localize("workTimeline.nextScene")}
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
                                {localize("workTimeline.previousSave")} ·{" "}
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
                                {localize("workTimeline.nextSave")} ·{" "}
                                {name(byRow.get(near.after.marker.row))} ·{" "}
                                {distance(near.after.ms, false)}
                              </button>
                            </li>
                          )}
                          {!near.near.length && !near.before && !near.after && (
                            <li>
                              {localize(
                                "workTimeline.noConfirmedSavesInThisSession",
                              )}
                            </li>
                          )}
                        </ul>
                      )}
                    </>
                  )}
                  {!inRender && (
                    <small>
                      {localize("workTimeline.notIncludedInTimelapse")}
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
                {localize("workTimeline.timelapse")}
                <small>{localize("workTimeline.createAndExport")}</small>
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
                {localize("workTimeline.manageRecordings")}
                <small>{localize("workTimeline.durationAndDeletion")}</small>
              </summary>
              <ul className="plain trackDelete">
                {tracks.map((t) => (
                  <li key={t.id}>
                    {windowLabel(t)} ·{" "}
                    {span(t.spans.reduce((n, r) => n + r.end - r.start, 0))}{" "}
                    <DeleteMedia
                      project={s.project}
                      target={{ track: t.id }}
                      label={localize(
                        "workTimeline.deleteWindowLabeltRecording",
                        { windowLabelt: String(windowLabel(t)) },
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
        {localize("workTimeline.viewFile")} <Icon name="arrow" />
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
        <small>{localize("workTimeline.thisSaveSWindowLinksHavenT")}</small>
        <button disabled={loading} onClick={more}>
          {localize("workTimeline.loadEarlierRecords")}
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
          {localize("workTimeline.linkedByYou")}: <b>{alias(marker.linked)}</b>{" "}
          <button
            aria-label={localize("workTimeline.unlinkLinked", {
              linked: String(alias(marker.linked)),
            })}
            onClick={() => link(marker, null)}
          >
            {localize("workTimeline.unlink")}
          </button>
        </p>
      )}
      {!!candidates.length && (
        <>
          <small>
            {localize("workTimeline.theseWindowsWereRecordingAtTheSame")}
          </small>
          <ul className="plain">
            {candidates.map((id) => (
              <li key={id}>
                {alias(id)}{" "}
                <button
                  aria-label={localize("workTimeline.linkAliasid", {
                    aliasid: String(alias(id)),
                  })}
                  onClick={() => link(marker, id)}
                >
                  {localize("workTimeline.link")}
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
      {manual && (
        <small>{localize("workTimeline.thisSaveHasNoFirstObservedTime")}</small>
      )}
      {manual && !!others.length && (
        <ul className="plain">
          {others.map((t) => (
            <li key={t.id}>
              {windowLabel(t)}{" "}
              <button
                aria-label={localize("workTimeline.linkWindowLabelt", {
                  windowLabelt: String(windowLabel(t)),
                })}
                onClick={() => link(marker, t.id)}
              >
                {localize("workTimeline.link")}
              </button>
            </li>
          ))}
        </ul>
      )}
      {!marker.linked && !candidates.length && !manual && (
        <small>
          {localize("workTimeline.noWindowWasRecordingAtThisMoment")}
        </small>
      )}
    </div>
  );
}
