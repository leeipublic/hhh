// Timelapse settings, progress and results for one work session. Results
// stay on this device unless the person takes an explicit action.
import { t as localize, tr } from "./i18n.js";
import { useEffect, useMemo, useRef, useState } from "react";
import type { Panel } from "./ProjectPanel";
import { useSlots } from "./slots";
import { Icon } from "./Icons";
import { mediaMessage } from "./errorText";
import {
  LENGTHS,
  bytes,
  clock,
  media,
  windowLabel,
  requestId,
  span,
  type Affected,
  type Aspect,
  type JobStatus,
  type Layout,
  type Range,
  type Render,
  type Track,
} from "./media";
import {
  covering,
  done,
  estimate,
  follow,
  frameAt,
  lengthOf,
  totalMs,
  usable,
} from "./timeline";

export const layoutText = (layout: Layout) =>
  ({
    single: localize("timelapse.perWindow"),
    split: localize("timelapse.split"),
    active: localize("timelapse.activeWindow"),
  })[layout];

const stateText = (state: Render["state"]) =>
  ({
    queued: localize("timelapse.queued"),
    planning: localize("timelapse.choosingScenes"),
    rendering: localize("timelapse.rendering"),
    verifying: localize("timelapse.checking"),
    ready: localize("timelapse.ready"),
    failed: localize("timelapse.failed"),
    cancelled: localize("timelapse.cancelled"),
  })[state];

export function Timelapse({
  panel,
  project,
  session,
  tracks,
  renders,
  at,
  zoom,
  changed,
  seek,
}: {
  panel: Panel;
  project: string;
  session: string;
  tracks: Track[];
  renders: Render[];
  /** The selected instant on the timeline, which can be pinned. */
  at?: number;
  /** The zoomed range, which can be left out. */
  zoom?: Range;
  changed: () => void;
  /** Moves the timeline to an original instant. */
  seek: (at: number) => void;
}) {
  const { TimelapseAction } = useSlots();
  const [preset, setPreset] = useState(60);
  const [custom, setCustom] = useState(false);
  // The custom field keeps what is typed; the length is read from it, so a
  // half-typed "1" on the way to "120" is never rewritten under the cursor.
  const [typed, type] = useState("60");
  const length = custom ? lengthOf(typed) : preset;
  const [layout, setLayout] = useState<Layout>(
    tracks.length > 1 ? "split" : "single",
  );
  const [skipped, skip] = useState<string[]>([]);
  const [excluded, exclude] = useState<Range[]>([]);
  const [hidden, hide] = useState<Range[]>([]);
  const [pins, pin] = useState<number[]>([]);
  const [aspect, setAspect] = useState<Aspect>("16:9");
  // Every job of the last build: one per window for the per-window layout.
  const [jobs, setJobs] = useState<JobStatus[]>();
  const [problem, fail] = useState<string>();
  const [note, tell] = useState<string>();
  const alive = useRef(true);
  useEffect(
    () => () => {
      alive.current = false;
    },
    [],
  );
  const chosen = tracks.filter((t) => !skipped.includes(t.id));
  const footage = useMemo(
    () => totalMs(usable(chosen, excluded)),
    [tracks, skipped, excluded],
  );
  const seconds = estimate(length, footage);
  const partial = chosen.filter((t) => t.gaps.length);
  const running = jobs?.filter((j) => !done(j.state)) ?? [];
  // Progress arrives at most twice a second; state changes come with it.
  // Polling goes on until every job has ended, and the page reloads as
  // each one ends so its state and result show.
  const waiting = running.map((j) => j.job).join();
  useEffect(() => {
    if (!jobs || !waiting) return;
    let current = true;
    const timer = window.setInterval(() => {
      media("media_status", { project }).then(
        (v) => {
          if (!alive.current || !current) return;
          const next = follow(jobs, v);
          setJobs(next.jobs);
          if (next.ended) changed();
        },
        () => {},
      );
    }, 500);
    return () => {
      current = false;
      window.clearInterval(timer);
    };
  }, [waiting]);
  const failed = jobs?.find((j) => j.state === "failed");
  async function build() {
    fail(undefined);
    tell(undefined);
    try {
      const v = await media("timelapse_build", {
        project,
        session,
        seconds: length,
        layout,
        tracks: skipped.length ? chosen.map((t) => t.id) : undefined,
        excluded,
        ...(hidden.length ? { hidden } : {}),
        pins,
        aspect,
      });
      if (alive.current)
        setJobs(
          (v.jobs ?? [v.job]).map((job) => ({
            job,
            state: "queued",
            progress: 0,
          })),
        );
    } catch (code) {
      if (alive.current) fail(String(code));
    }
  }
  const options: Layout[] = ["single", "split", "active"];
  return (
    <section className="timelapse" aria-label={localize("timelapse.timelapse")}>
      <h3>{localize("timelapse.timelapse")}</h3>
      <fieldset>
        <legend>{localize("timelapse.length")}</legend>
        <div className="choices">
          {LENGTHS.map((s) => (
            <button
              key={s}
              aria-pressed={!custom && preset === s}
              onClick={() => {
                setCustom(false);
                setPreset(s);
              }}
            >
              {localize("timelapse.sS", { s: String(s) })}
            </button>
          ))}
          <button
            aria-pressed={custom}
            onClick={() => {
              if (!custom) type(String(preset));
              setCustom(true);
            }}
          >
            {localize("timelapse.custom")}
          </button>
        </div>
        {custom && (
          <label>
            {localize("timelapse.lengthSeconds")}{" "}
            <input
              type="number"
              min={5}
              max={3600}
              value={typed}
              onChange={(e) => type(e.target.value)}
              onBlur={() => type(String(length))}
            />
          </label>
        )}
      </fieldset>
      <fieldset>
        <legend>{localize("timelapse.layout")}</legend>
        <div className="choices">
          {options.map((v) => (
            <button
              key={v}
              aria-pressed={layout === v}
              onClick={() => setLayout(v)}
            >
              {layoutText(v)}
            </button>
          ))}
        </div>
        {layout === "active" && (
          <small>
            {localize("timelapse.switchesToTheActiveWindowOnlyWhen")}
          </small>
        )}
        {tracks.length > 1 &&
          tracks.map((t) => (
            <label key={t.id}>
              <input
                type="checkbox"
                checked={!skipped.includes(t.id)}
                onChange={(e) =>
                  skip((v) =>
                    e.target.checked
                      ? v.filter((id) => id !== t.id)
                      : [...v, t.id],
                  )
                }
              />{" "}
              {windowLabel(t)}
            </label>
          ))}
      </fieldset>
      <fieldset>
        <legend>{localize("timelapse.aspectRatio")}</legend>
        <div className="choices">
          {(["16:9", "9:16", "1:1"] as Aspect[]).map((v) => (
            <button
              key={v}
              aria-pressed={aspect === v}
              onClick={() => setAspect(v)}
            >
              {v}
            </button>
          ))}
        </div>
        <small>
          {localize("timelapse.keepsProportionsAndFillsTheRestWith")}
        </small>
      </fieldset>
      <fieldset>
        <legend>{localize("timelapse.leftOutRangesAndPinnedScenes")}</legend>
        <div className="choices">
          <button
            disabled={!zoom}
            onClick={() => zoom && exclude((v) => [...v, zoom])}
          >
            {localize("timelapse.leaveOutZoomedRange")}
          </button>
          <button
            disabled={
              !zoom ||
              hidden.length >= 128 ||
              hidden.some((r) => r.start === zoom.start && r.end === zoom.end)
            }
            onClick={() => zoom && hide((v) => [...v, zoom])}
          >
            {localize("timelapse.hideAllWindowsInZoomedRange")}
          </button>
          <button
            disabled={at == null || pins.includes(at)}
            onClick={() =>
              at != null && pin((v) => [...v, at].sort((a, b) => a - b))
            }
          >
            {localize("timelapse.pinSelectedMoment")}
          </button>
        </div>
        {!!hidden.length && (
          <small>
            {localize("timelapse.onlyThisTimelapseIsMaskedOriginalsAnd")}
          </small>
        )}
        {!!(excluded.length + hidden.length + pins.length) && (
          <ul className="plain">
            {hidden.map((r, i) => (
              <li key={"h" + i}>
                {localize("timelapse.hidden")} {clock(r.start)} – {clock(r.end)}{" "}
                <button
                  onClick={() => hide((v) => v.filter((_, k) => k !== i))}
                >
                  {localize("timelapse.unmask")}
                </button>
              </li>
            ))}
            {excluded.map((r, i) => (
              <li key={"x" + i}>
                {localize("timelapse.leftOut")} {clock(r.start)} –{" "}
                {clock(r.end)}{" "}
                <button
                  onClick={() => exclude((v) => v.filter((_, k) => k !== i))}
                >
                  {localize("timelapse.restore")}
                </button>
              </li>
            ))}
            {pins.map((t) => (
              <li key={"p" + t}>
                ★ {localize("timelapse.pinned")} {clock(t)}{" "}
                <button onClick={() => pin((v) => v.filter((k) => k !== t))}>
                  {localize("timelapse.unpin")}
                </button>
              </li>
            ))}
          </ul>
        )}
      </fieldset>
      {seconds ? (
        <p role="status">
          {localize("timelapse.expectedLengthAbout")}
          {span(seconds * 1000)}
          {seconds < length &&
            localize("timelapse.theFootageIsShortSoTheResult")}
        </p>
      ) : (
        <p role="status">{mediaMessage("no_scenes")}</p>
      )}
      {!!partial.length && !!seconds && (
        <small>
          {tr(
            `${partial.map(windowLabel).join(", ")}에는 녹화 공백이 있어요. 그 구간은 빼고 만들어요.`,
            `${partial.map(windowLabel).join(", ")} ${partial.length === 1 ? "has" : "have"} recording gaps. Those ranges are left out.`,
          )}
        </small>
      )}
      <div className="actions">
        <button
          className="solid"
          disabled={!seconds || !!running.length}
          onClick={build}
        >
          {localize("timelapse.makeTimelapse")}
        </button>
      </div>
      {!!running.length && jobs && (
        <div className="jobProgress">
          {running.map((j) => (
            <label key={j.job}>
              {jobs.length > 1 && `${jobs.indexOf(j) + 1}/${jobs.length} · `}
              {stateText(j.state)} · {Math.round(j.progress * 100)}%
              <progress max={1} value={j.progress} />
            </label>
          ))}
          <button
            onClick={() => {
              const ids = running.map((j) => j.job);
              Promise.all(
                ids.map((job) => media("timelapse_cancel", { job })),
              ).then(
                () => {
                  if (!alive.current) return;
                  setJobs((v) =>
                    v?.map((j) =>
                      ids.includes(j.job) ? { ...j, state: "cancelled" } : j,
                    ),
                  );
                  changed();
                },
                (code) => alive.current && fail(String(code)),
              );
            }}
          >
            {localize("timelapse.cancel")}
          </button>
        </div>
      )}
      {failed && (
        <div role="alert">
          {mediaMessage(failed.reason)}{" "}
          <button onClick={build}>{localize("timelapse.makeAgain")}</button>
        </div>
      )}
      {jobs?.some((j) => j.state === "cancelled") && (
        <small role="status">
          {localize("timelapse.cancelledTheOriginalRecordingIsUnchanged")}
        </small>
      )}
      {problem && <div role="alert">{mediaMessage(problem)}</div>}
      {!!renders.length && (
        <>
          <h4>{localize("timelapse.timelapsesOnThisDevice")}</h4>
          <small>
            {localize("timelapse.theseResultsAreSavedOnThisDevice")}
          </small>
          <ul className="renders">
            {renders.map((r) => (
              <li key={r.job}>
                <span>
                  {layoutText(r.layout)} · {span(r.seconds * 1000)} ·{" "}
                  {stateText(r.state)}
                </span>
                {r.state === "ready" && (
                  <small>
                    {r.hidden?.length
                      ? localize("timelapse.maskedRanges") +
                        " · " +
                        r.hidden
                          .map(
                            ({ start, end }) =>
                              clock(start) + " – " + clock(end),
                          )
                          .join(", ")
                      : localize("timelapse.noRangeMasks")}
                  </small>
                )}
                {r.state === "ready" && r.frames?.length ? (
                  <FrameBrowser render={r} tracks={tracks} seek={seek} />
                ) : null}
                <div className="actions">
                  {r.state === "ready" && r.version && (
                    <button
                      className="border"
                      onClick={() =>
                        media("media_export", {
                          render: r.job,
                          version: r.version!,
                          request: requestId(),
                        }).then(
                          (v) =>
                            alive.current &&
                            tell(
                              v.state === "saved"
                                ? localize(
                                    "timelapse.exportedAsMP4TheExportedFileIs",
                                  )
                                : localize("timelapse.exportCancelled"),
                            ),
                          (code) => alive.current && fail(String(code)),
                        )
                      }
                    >
                      <Icon name="save" />
                      {localize("timelapse.exportAsMP4")}
                    </button>
                  )}
                  {TimelapseAction && r.state === "ready" && r.version && (
                    <TimelapseAction
                      panel={panel}
                      project={project}
                      session={session}
                      job={r.job}
                      version={r.version}
                    />
                  )}
                  <DeleteMedia
                    project={project}
                    target={{ render: r.job }}
                    label={localize("timelapse.deleteTimelapse")}
                    changed={changed}
                  />
                </div>
              </li>
            ))}
          </ul>
          {note && <small role="status">{note}</small>}
        </>
      )}
    </section>
  );
}

/** Steps through a result and names the original moment and windows. */
export function FrameBrowser({
  render,
  tracks,
  seek,
}: {
  render: Render;
  tracks: Track[];
  seek: (at: number) => void;
}) {
  const frames = render.frames ?? [];
  const last = Math.max(0, ...frames.map((f) => f.output));
  const [output, set] = useState(0);
  const frame = frameAt(frames, output);
  return (
    <div className="frameBrowser">
      <label>
        {localize("timelapse.resultPosition")}{" "}
        <input
          type="range"
          min={0}
          max={last}
          value={output}
          onChange={(e) => set(+e.target.value)}
        />
      </label>
      {frame && (
        <small>
          {localize("timelapse.originalTime")}
          {clock(frame.at)} ·{" "}
          {covering(tracks, frame.at).map(windowLabel).join(", ") ||
            localize("timelapse.noWindow")}{" "}
          <button onClick={() => seek(frame.at)}>
            {localize("timelapse.showOnTimeline")}
          </button>
        </small>
      )}
    </div>
  );
}

/** Deletes recordings or results after showing what goes with them. */
export function DeleteMedia({
  project,
  target,
  label,
  changed,
}: {
  project: string;
  target: { run?: string; track?: string; render?: string };
  label: string;
  changed: () => void;
}) {
  const [impact, preview] = useState<Affected>();
  const [problem, fail] = useState<string>();
  // A confirmation names the preview it answers; if more was recorded
  // since, the app refuses and the new impact is shown instead.
  const ask = (confirm?: string) =>
    media("media_delete", { project, ...target, confirm }).then(
      (v) => {
        fail(undefined);
        if (confirm === undefined) preview(v.affected);
        else {
          preview(undefined);
          changed();
        }
      },
      (code) => {
        fail(String(code));
        if (code === "stale" && confirm !== undefined)
          media("media_delete", { project, ...target }).then(
            (v) => preview(v.affected),
            () => preview(undefined),
          );
      },
    );
  return (
    <>
      {!impact ? (
        <button onClick={() => ask()}>{label}</button>
      ) : (
        <div className="deleteImpact" role="group" aria-label={label}>
          <small>
            {tr(
              `창 녹화 ${impact.tracks}개와 타임랩스 ${impact.renders}개, ${bytes(impact.bytes)}가 이 기기에서 지워져요. 되돌릴 수 없어요. 내보낸 MP4 파일은 앱 밖에 남아요.`,
              `${impact.tracks} window ${impact.tracks === 1 ? "recording" : "recordings"} and ${impact.renders} ${impact.renders === 1 ? "timelapse" : "timelapses"} (${bytes(impact.bytes)}) will be deleted from this device. This can’t be undone. Exported MP4 files stay outside the app.`,
            )}
          </small>
          <button onClick={() => preview(undefined)}>
            {localize("timelapse.cancel2")}
          </button>
          <button className="solid" onClick={() => ask(impact.version)}>
            {localize("timelapse.delete")}
          </button>
        </div>
      )}
      {problem && <small role="alert">{mediaMessage(problem)}</small>}
    </>
  );
}
