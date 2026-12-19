// The integrated work timeline of one session: work state, saves, app
// activity where it was recorded, window tracks with their gaps and
// timelapse results on one axis. Being on screen when a file was saved
// never makes a window the author of that save: the person links it.
import {
  useEffect,
  useId,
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
import type { Preview } from "./SessionApps";
import {
  clock,
  media,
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
import "./timeline.css";

type Selection = { at: number; row?: number };

const kindText = () => ({
  running: tr("기록 중", "Recording"),
  manual: tr("일시정지", "Paused"),
  auto: tr("자동 일시정지", "Auto-pause"),
  gap: tr("확인 불가", "Unknown"),
});

const playerText = (state: string) =>
  ({
    playing: tr("재생 중", "Playing"),
    paused: tr("멈춤", "Paused"),
  })[state] ?? tr("준비 중", "Preparing");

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
  s,
  rows,
  go,
}: {
  s: Session;
  /** The session's saves, as the detail screen already lists them. */
  rows: Row[];
  go: (row: number) => void;
}) {
  const [open, toggle] = useState(false);
  const [page, setPage] = useState<Page>();
  const [problem, fail] = useState<string>();
  const [loading, load] = useState(false);
  const [zoomed, zoom] = useState<Range>();
  const [chosen, select] = useState<Selection>();
  const [view, setView] = useState<Layout>("split");
  const [single, pickTrack] = useState<string>();
  const [position, setPosition] = useState<string>();
  const [apps, setApps] = useState<Range[]>([]);
  const [reloads, reload] = useState(0);
  const panel = useId();
  const seeks = useRef(sequence());
  const pages = useRef(sequence());
  const whole = { start: s.parts[0].at, end: s.parts.at(-1)!.to };
  const axis = zoomed ?? whole;
  // Load the first page when opened and after every change.
  useEffect(() => {
    if (!open) return;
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
  // The state poll re-renders this panel; measure footage once per page.
  const covered = useMemo(() => coveredMs(page?.tracks ?? []), [page]);
  const renders = page?.renders ?? [];
  const ready = renders.filter((r) => r.state === "ready" && r.frames?.length);
  const shown =
    view === "single"
      ? tracks.filter((t) => t.id === (single ?? tracks[0]?.id))
      : tracks;
  const alias = (id?: string | null) =>
    tracks.find((t) => t.id === id)?.alias ?? tr("창", "Window");
  const current =
    chosen?.row != null ? markers.findIndex((m) => m.row === chosen.row) : -1;
  const marker = current >= 0 ? markers[current] : undefined;
  const list = useMemo(
    () =>
      entries(markers, tracks).filter(
        (e) => e.at >= axis.start && e.at <= axis.end,
      ),
    [markers, tracks, axis.start, axis.end],
  );
  // The player shows the chosen layout's result, else one window: the one
  // the person linked, the chosen one, or the first with footage.
  const target = (at: number, row?: number) => {
    const render = ready.find((r) => r.layout === view);
    if (view !== "single" && render) return { render: render.job };
    const linked = markers.find((m) => m.row === row)?.linked;
    const track = linked ?? single ?? covering(shown, at)[0]?.id;
    return track ? { track } : undefined;
  };
  // Moves the native player; only the newest answer is shown.
  function seekTo(at: number, row?: number) {
    select({ at, row });
    const goal = target(at, row);
    if (!goal) return;
    const seq = seeks.current.next();
    media("media_seek", { target: goal, at, seq }).then(
      (v) => {
        if (seeks.current.current(seq) && v?.seq === seq)
          setPosition(clock(v.at) + " · " + playerText(v.state));
      },
      () => seeks.current.current(seq) && setPosition(undefined),
    );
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
  const describe = (e: Entry) =>
    e.kind === "save"
      ? "◆ " + name(byRow.get(e.marker.row))
      : e.kind === "gap"
        ? e.track.alias +
          " · " +
          tr("공백", "gap") +
          " " +
          clock(e.at) +
          " – " +
          clock(e.end) +
          " · " +
          gapText(e.reason)
        : e.track.alias +
          " · " +
          (e.kind === "start"
            ? tr("녹화 시작", "recording starts")
            : tr("녹화 끝", "recording ends"));
  return (
    <section className="box workTimeline">
      <button
        className="fold"
        aria-expanded={open}
        aria-controls={panel}
        onClick={() => toggle(!open)}
      >
        <span>
          <Icon name={open ? "down" : "arrow"} />
          {tr("작업 타임라인", "Work timeline")}
        </span>
        <span className="hint">
          {tr("작업 시간 ", "Work time ")}
          {span(unionMs([s]))}
          {!!tracks.length && (
            <>
              {" · "}
              {tr("창 녹화 ", "Window footage ")}
              {span(covered)}
            </>
          )}{" "}
          · {open ? tr("접기", "Collapse") : tr("펼치기", "Expand")}
        </span>
      </button>
      <div id={panel} className="detail" hidden={!open}>
        {open && (
          <>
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
            <div className="timelineTools">
              <div
                role="group"
                aria-label={tr("확대", "Zoom")}
                className="choices"
              >
                <button aria-pressed={!zoomed} onClick={() => zoom(undefined)}>
                  {tr("전체", "Whole")}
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
                          {t.alias}
                        </option>
                      ))}
                    </select>
                  )}
                </div>
              )}
            </div>
            <div
              className="lanesFrame"
              role="group"
              tabIndex={0}
              aria-label={tr(
                "작업 타임라인. 왼쪽·오른쪽 화살표로 저장 사이를 이동해요.",
                "Work timeline. Use the left and right arrows to move between saves.",
              )}
              onKeyDown={(e) => {
                if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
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
                          aria-current={chosen?.row === m.row}
                          style={{ left: at + "%" }}
                          onClick={() => seekTo(m.at, m.row)}
                        >
                          ◆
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
                  <Lane key={t.id} label={t.alias}>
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
                {chosen && point(chosen.at, axis) != null && (
                  // The rails start after the 88px names and an 8px gap.
                  <span
                    className="cursor"
                    style={{
                      left: `calc(96px + (100% - 96px) * ${point(chosen.at, axis)! / 100})`,
                    }}
                  />
                )}
              </div>
              <p className="lanesStatus" aria-live="polite">
                {chosen
                  ? (marker ? "◆ " + name(byRow.get(marker.row)) + " · " : "") +
                    clock(chosen.at)
                  : tr("선택한 시각 없음", "Nothing selected")}
              </p>
            </div>
            {tracks.length > 0 && (
              <label className="position">
                {tr("재생 위치", "Playback position")}
                <input
                  type="range"
                  min={axis.start}
                  max={axis.end}
                  step={1000}
                  value={Math.min(
                    axis.end,
                    Math.max(axis.start, chosen?.at ?? axis.start),
                  )}
                  onChange={(e) => seekTo(+e.target.value)}
                />
                {position && <small>{position}</small>}
              </label>
            )}
            {chosen && (
              <div
                className="timelineMoment"
                role="region"
                aria-label={tr("선택한 시각", "Selected moment")}
              >
                <strong>{clock(chosen.at)}</strong>
                {marker ? (
                  <SaveLinks
                    marker={marker}
                    file={name(byRow.get(marker.row))}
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
                    <small>
                      {covering(tracks, chosen.at)
                        .map((t) => t.alias)
                        .join(", ") ||
                        tr(
                          "이 시각에 녹화된 창이 없어요.",
                          "No window was recorded at this time.",
                        )}
                    </small>
                    {!covering(tracks, chosen.at).length &&
                      nextScene(tracks, chosen.at) != null && (
                        <button
                          onClick={() => seekTo(nextScene(tracks, chosen.at)!)}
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
            <ol
              className="timeList"
              aria-label={tr("시간순 목록", "Time list")}
            >
              {list.map((e, i) => (
                <li
                  key={i}
                  aria-current={
                    e.kind === "save" && chosen?.row === e.marker.row
                  }
                >
                  <time dateTime={new Date(e.at).toISOString()}>
                    {clock(e.at)}
                  </time>{" "}
                  <button
                    onClick={() =>
                      e.kind === "save"
                        ? seekTo(e.at, e.marker.row)
                        : seekTo(e.at)
                    }
                  >
                    {describe(e)}
                  </button>
                </li>
              ))}
              {!list.length && (
                <li>
                  {tr(
                    "이 구간에는 저장이나 녹화가 없어요.",
                    "No saves or recordings in this range.",
                  )}
                </li>
              )}
            </ol>
            {page?.next && (
              <button disabled={loading} onClick={more}>
                {tr("이전 기록 더 보기", "Load earlier records")}
              </button>
            )}
            {!!tracks.length && (
              <ul className="plain trackDelete">
                {tracks.map((t) => (
                  <li key={t.id}>
                    {t.alias} ·{" "}
                    {span(t.spans.reduce((n, r) => n + r.end - r.start, 0))}{" "}
                    <DeleteMedia
                      project={s.project}
                      target={{ track: t.id }}
                      label={tr(
                        `${t.alias} 녹화 삭제`,
                        `Delete ${t.alias} recording`,
                      )}
                      changed={() => reload((n) => n + 1)}
                    />
                  </li>
                ))}
              </ul>
            )}
            {!!tracks.length && (
              <Timelapse
                project={s.project}
                session={s.id}
                tracks={tracks}
                renders={renders}
                at={chosen?.at}
                zoom={zoomed}
                changed={() => reload((n) => n + 1)}
                seek={(at) => seekTo(at)}
              />
            )}
          </>
        )}
      </div>
    </section>
  );
}

function Lane({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="lane">
      <span className="laneName">{label}</span>
      <div className="laneRail">{children}</div>
    </div>
  );
}

/** Save → window: the person's link first, then the windows recording at
 * that moment as candidates. */
function SaveLinks({
  marker,
  file,
  tracks,
  alias,
  link,
  open,
  more,
  loading,
}: {
  marker: Marker;
  file: string;
  tracks: Track[];
  alias: (id?: string | null) => string;
  link: (m: Marker, track: string | null) => void;
  open: () => void;
  /** Loads the next page, when this save is not on a loaded one. */
  more?: () => void;
  loading: boolean;
}) {
  const header = (
    <span>
      ◆ {file}{" "}
      <button onClick={open}>
        {tr("파일 보기", "View file")} <Icon name="arrow" />
      </button>
    </span>
  );
  if (more)
    return (
      <div className="saveLinks">
        {header}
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
              {t.alias}{" "}
              <button
                aria-label={tr(`${t.alias} 연결`, `Link ${t.alias}`)}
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
