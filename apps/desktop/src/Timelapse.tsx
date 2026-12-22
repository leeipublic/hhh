// Timelapse settings, progress and results for one work session. Results
// stay on this device unless the person takes an explicit action.
import { useEffect, useMemo, useRef, useState } from "react";
import type { Panel } from "./ProjectPanel";
import { useSlots } from "./slots";
import { tr } from "./i18n.js";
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
    single: tr("창별", "Per window"),
    split: tr("분할", "Split"),
    active: tr("활성 창", "Active window"),
  })[layout];

const stateText = (state: Render["state"]) =>
  ({
    queued: tr("대기 중", "Queued"),
    planning: tr("장면 고르는 중", "Choosing scenes"),
    rendering: tr("만드는 중", "Rendering"),
    verifying: tr("확인 중", "Checking"),
    ready: tr("준비됨", "Ready"),
    failed: tr("실패", "Failed"),
    cancelled: tr("취소됨", "Cancelled"),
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
    <section className="timelapse" aria-label={tr("타임랩스", "Timelapse")}>
      <h3>{tr("타임랩스", "Timelapse")}</h3>
      <fieldset>
        <legend>{tr("길이", "Length")}</legend>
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
              {tr(`${s}초`, `${s} s`)}
            </button>
          ))}
          <button
            aria-pressed={custom}
            onClick={() => {
              if (!custom) type(String(preset));
              setCustom(true);
            }}
          >
            {tr("직접 입력", "Custom")}
          </button>
        </div>
        {custom && (
          <label>
            {tr("길이(초)", "Length (seconds)")}{" "}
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
        <legend>{tr("배치", "Layout")}</legend>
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
            {tr(
              "맨 앞 창 신호를 믿을 수 있을 때만 활성 창으로 바꿔요. 구분할 수 없으면 분할로 만들어요.",
              "Switches to the active window only when its signal is reliable; otherwise uses the split layout.",
            )}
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
        <legend>{tr("화면 비율", "Aspect ratio")}</legend>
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
          {tr(
            "비율을 유지하고 남는 부분은 여백으로 채워요.",
            "Keeps proportions and fills the rest with margins.",
          )}
        </small>
      </fieldset>
      <fieldset>
        <legend>
          {tr("제외 구간과 고정 장면", "Left-out ranges and pinned scenes")}
        </legend>
        <div className="choices">
          <button
            disabled={!zoom}
            onClick={() => zoom && exclude((v) => [...v, zoom])}
          >
            {tr("확대한 구간 제외", "Leave out zoomed range")}
          </button>
          <button
            disabled={
              !zoom ||
              hidden.length >= 128 ||
              hidden.some((r) => r.start === zoom.start && r.end === zoom.end)
            }
            onClick={() => zoom && hide((v) => [...v, zoom])}
          >
            {tr(
              "확대한 구간의 모든 창 가리기",
              "Hide all windows in zoomed range",
            )}
          </button>
          <button
            disabled={at == null || pins.includes(at)}
            onClick={() =>
              at != null && pin((v) => [...v, at].sort((a, b) => a - b))
            }
          >
            {tr("선택한 시각 고정", "Pin selected moment")}
          </button>
        </div>
        {!!hidden.length && (
          <small>
            {tr(
              "이 타임랩스에만 적용돼요. 원본과 별도 공유 클립에는 화면이 남아요.",
              "Only this timelapse is masked. Originals and separate shared clips keep their images.",
            )}
          </small>
        )}
        {!!(excluded.length + hidden.length + pins.length) && (
          <ul className="plain">
            {hidden.map((r, i) => (
              <li key={"h" + i}>
                {tr("가림", "Hidden")} {clock(r.start)} – {clock(r.end)}{" "}
                <button
                  onClick={() => hide((v) => v.filter((_, k) => k !== i))}
                >
                  {tr("가림 해제", "Unmask")}
                </button>
              </li>
            ))}
            {excluded.map((r, i) => (
              <li key={"x" + i}>
                {tr("제외", "Left out")} {clock(r.start)} – {clock(r.end)}{" "}
                <button
                  onClick={() => exclude((v) => v.filter((_, k) => k !== i))}
                >
                  {tr("되돌리기", "Restore")}
                </button>
              </li>
            ))}
            {pins.map((t) => (
              <li key={"p" + t}>
                ★ {tr("고정", "Pinned")} {clock(t)}{" "}
                <button onClick={() => pin((v) => v.filter((k) => k !== t))}>
                  {tr("고정 해제", "Unpin")}
                </button>
              </li>
            ))}
          </ul>
        )}
      </fieldset>
      {seconds ? (
        <p role="status">
          {tr("예상 길이 약 ", "Expected length about ")}
          {span(seconds * 1000)}
          {seconds < length &&
            tr(
              " · 녹화된 장면이 짧아 목표보다 짧게 만들어요. 같은 장면을 반복하지 않아요.",
              " · The footage is short, so the result is shorter than chosen. Scenes are not repeated.",
            )}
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
          {tr("타임랩스 만들기", "Make timelapse")}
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
            {tr("만들기 취소", "Cancel")}
          </button>
        </div>
      )}
      {failed && (
        <div role="alert">
          {mediaMessage(failed.reason)}{" "}
          <button onClick={build}>{tr("다시 만들기", "Make again")}</button>
        </div>
      )}
      {jobs?.some((j) => j.state === "cancelled") && (
        <small role="status">
          {tr(
            "만들기를 취소했어요. 원본 녹화는 그대로예요.",
            "Cancelled. The original recording is unchanged.",
          )}
        </small>
      )}
      {problem && <div role="alert">{mediaMessage(problem)}</div>}
      {!!renders.length && (
        <>
          <h4>{tr("이 기기의 타임랩스", "Timelapses on this device")}</h4>
          <small>
            {tr(
              "기기에 저장된 결과예요. MP4 파일이 필요하면 내보내기를 누르세요.",
              "These results are saved on this device. Use Export for an MP4 file.",
            )}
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
                      ? tr("구간 가림", "Masked ranges") +
                        " · " +
                        r.hidden
                          .map(
                            ({ start, end }) =>
                              clock(start) + " – " + clock(end),
                          )
                          .join(", ")
                      : tr("구간 가림 없음", "No range masks")}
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
                                ? tr(
                                    "MP4로 내보냈어요. 내보낸 파일은 앱 밖에 있어 여기서 지워도 남아요.",
                                    "Exported as MP4. The exported file is outside the app and stays if you delete it here.",
                                  )
                                : tr(
                                    "내보내기를 취소했어요.",
                                    "Export cancelled.",
                                  ),
                            ),
                          (code) => alive.current && fail(String(code)),
                        )
                      }
                    >
                      <Icon name="save" />
                      {tr("MP4로 내보내기…", "Export as MP4…")}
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
                    label={tr("타임랩스 삭제", "Delete timelapse")}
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
        {tr("결과 위치", "Result position")}{" "}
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
          {tr("원래 시각 ", "Original time ")}
          {clock(frame.at)} ·{" "}
          {covering(tracks, frame.at).map(windowLabel).join(", ") ||
            tr("창 없음", "No window")}{" "}
          <button onClick={() => seek(frame.at)}>
            {tr("타임라인에서 보기", "Show on timeline")}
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
            {tr("취소", "Cancel")}
          </button>
          <button className="solid" onClick={() => ask(impact.version)}>
            {tr("삭제", "Delete")}
          </button>
        </div>
      )}
      {problem && <small role="alert">{mediaMessage(problem)}</small>}
    </>
  );
}
