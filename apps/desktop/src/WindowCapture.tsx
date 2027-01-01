// Window recording for the current project, next to its file recording.
// The native side decides every state shown here; this screen never guesses
// whether a window is recording. Stops call the host directly so a running
// command can never hold them back.
import { t as localize } from "./i18n.js";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { output } from "./recordOptions";
import { useSlots, useSnapshot } from "./slots";
import { Icon } from "./Icons";
import { mediaMessage, gapText } from "./errorText";
import type { Project, Session } from "./log";
import {
  CONSENT,
  LENGTHS,
  bytes,
  clock,
  hourlyBytes,
  media,
  windowLabel,
  requestId,
  type AutoTimelapse,
  type Mask,
  type MediaStatus,
  type MediaTrack,
  type Mode,
  type Picked,
  type Support,
} from "./media";
import "./timeline.css";

const trackText = (t: MediaTrack) =>
  ({
    connecting: localize("windowCapture.connecting"),
    recording: localize("windowCapture.recording"),
    paused: localize("windowCapture.paused"),
    gap: localize("windowCapture.gap"),
    stopped: localize("windowCapture.stopped"),
    failed: localize("windowCapture.failed"),
  })[t.state];

const modeText = (mode: Mode) =>
  ({
    smart: [
      localize("windowCapture.smartRecommended"),
      localize("windowCapture.keepsASceneOnlyWhenTheWindow"),
    ],
    interval: [
      localize("windowCapture.interval"),
      localize("windowCapture.keepsOneScenePerInterval"),
    ],
    normal: [
      localize("windowCapture.video"),
      localize("windowCapture.keepsContinuousVideoUsesTheMostStorage"),
    ],
  })[mode];

/** Ready-made areas to leave out, as fractions of the window. */
const presets = (): [string, Mask][] => [
  [localize("windowCapture.topStripMenusTabs"), { x: 0, y: 0, w: 1, h: 0.1 }],
  [localize("windowCapture.bottomStrip"), { x: 0, y: 0.9, w: 1, h: 0.1 }],
  [localize("windowCapture.leftPanel"), { x: 0, y: 0, w: 0.25, h: 1 }],
  [localize("windowCapture.rightPanel"), { x: 0.75, y: 0, w: 0.25, h: 1 }],
];

function discard(token: string) {
  void media("media_discard", { token }).catch(() => {});
}

export function WindowCapture({
  choices,
  add,
  p,
  active,
  status,
}: {
  choices?: boolean;
  add?: () => void;
  p: Project;
  active?: Session;
  /** This project's entry in the state poll. */
  status?: MediaStatus;
}) {
  const [support, setSupport] = useState<Support>();
  const [fresh, setFresh] = useState<MediaStatus>();
  const [picked, pick] = useState<Picked>();
  const [problem, fail] = useState<string>();
  const [busy, block] = useState(false);
  const [stopping, stop] = useState<string[]>([]);
  const heading = useId();
  const alive = useRef(true);
  // An emergency stop also invalidates any picker or start still in flight.
  const emergency = useRef(0);
  const reason = useRef<HTMLDivElement>(null);
  useEffect(() => {
    alive.current = true;
    media("media_support", {}).then(
      (v) => alive.current && v && typeof v === "object" && setSupport(v),
      () => {},
    );
    return () => {
      alive.current = false;
    };
  }, []);
  // The poll is newer than an answer read after a command.
  useEffect(() => setFresh(undefined), [status]);
  const now = fresh ?? status;
  const session = active?.state === "running" ? active : undefined;
  const run = now?.run;
  const data = useSnapshot();
  const { recordingContext } = useSlots();
  const generation = data && recordingContext?.(data)?.generation;
  // A selection must never migrate to a different login, session or run.
  const selection = useRef(0);
  useLayoutEffect(() => {
    selection.current++;
    pick(undefined);
    fail(undefined);
    return () => {
      selection.current++;
    };
  }, [p.id, p.scopeRevision, session?.id, generation, run, choices]);
  useLayoutEffect(() => {
    if (choices && picked) return () => discard(picked.token);
  }, [choices, picked]);
  // The confirmation closes on a failure; its reason sits below the button
  // and can be outside a small window.
  useEffect(() => {
    reason.current?.scrollIntoView({ block: "nearest" });
  }, [problem]);
  if (!now && !support?.built) return null;
  const available = !!support?.available;
  const tracks = now?.tracks ?? [];
  const live = tracks.filter(
    (t) => t.state !== "stopped" && t.state !== "failed",
  );
  // New windows inherit what was approved for the run, even after one
  // output has stopped on an existing window.
  const outputs =
    choices && run
      ? output({ images: !!now?.addImages, video: !!now?.addVideo })
      : undefined;
  const full = live.length >= (support?.maxWindows ?? 0);
  const reload = () =>
    media("media_status", { project: p.id }).then(
      (v) => alive.current && v && setFresh(v),
      () => {},
    );
  const cannotChoose = busy || full || !!(choices && (run ? !outputs : !add));
  async function choose() {
    if (!session || cannotChoose) return;
    if (choices && !run) return add?.();
    const current = ++selection.current;
    const valid = () => alive.current && current === selection.current;
    block(true);
    fail(undefined);
    try {
      const v = await media("media_pick", {
        project: p.id,
        session: session.id,
        scopeRevision: p.scopeRevision ?? 0,
        request: requestId(),
      });
      if (valid()) pick(v);
      else if (choices) discard(v.token);
    } catch (code) {
      if (valid()) fail(String(code));
    } finally {
      if (alive.current) block(false);
    }
  }
  async function halt(key: string, call: () => Promise<unknown>) {
    stop((v) => [...v, key]);
    fail(undefined);
    try {
      await call();
    } catch (code) {
      if (alive.current) fail(String(code));
    } finally {
      if (alive.current) stop((v) => v.filter((k) => k !== key));
      void reload();
    }
  }
  const count = (state: MediaTrack["state"]) =>
    tracks.filter((t) => t.state === state).length;
  const recording = count("recording");
  const connecting = count("connecting");
  const description = now?.images
    ? [
        now.imageCount
          ? localize("recordStart.count", { n: now.imageCount })
          : localize("recordStart.waiting"),
        now.video && localize("recordStart.recording"),
      ]
        .filter(Boolean)
        .join(" · ")
    : localize("recordStart.recording");
  const emergencyButton = (
    <button
      className="solid"
      disabled={stopping.includes("all")}
      onClick={() => {
        selection.current++;
        emergency.current++;
        pick(undefined);
        void halt("all", () => media("media_stop_all", {}));
      }}
    >
      <Icon name="stop" />
      {choices
        ? localize("recordStart.stopAll")
        : localize("windowCapture.stopAllWindowRecordingNow")}
    </button>
  );
  const masks = live.reduce((n, t) => n + (t.masks ?? 0), 0);
  return (
    <section className="windowCapture" aria-labelledby={heading}>
      <div className="spread">
        <strong id={heading}>
          {choices
            ? localize("recordStart.capture")
            : localize("windowCapture.windowRecording")}
        </strong>
        <small>
          {choices && recording
            ? description
            : recording
              ? localize("windowCapture.recordingWindows", {
                  count: recording,
                  shown: String(recording),
                })
              : connecting
                ? localize("windowCapture.connecting")
                : live.length
                  ? localize("windowCapture.noWindowsRecordingRightNow")
                  : localize("windowCapture.off")}
        </small>
      </div>
      <small>
        {choices
          ? localize("recordStart.alert")
          : localize("windowCapture.recordOnlyTheWindowsYouChooseWithout")}
      </small>
      {support && !available && (
        <p className="mediaNote" role="status">
          <Icon name="lock" />
          {support.reason === "unsupported"
            ? localize("windowCapture.windowRecordingIsUnavailableOnThisDevice")
            : mediaMessage(support.reason ?? "unsupported")}
        </p>
      )}
      {!!tracks.length && (
        <p className="mediaCounts">
          {(!choices || now?.video) && (
            <span>
              <Icon name="play" />
              {localize("windowCapture.recordingRecording", {
                recording: String(recording),
              })}
            </span>
          )}
          {!!connecting && (
            <span>
              {localize("windowCapture.connectingConnecting", {
                connecting: String(connecting),
              })}
            </span>
          )}
          {!!count("paused") && (
            <span>
              <Icon name="pause" />
              {localize("windowCapture.pausedCountpaused", {
                countpaused: String(count("paused")),
              })}
            </span>
          )}
          {!!masks && (
            <span>
              <Icon name="lock" />
              {localize("windowCapture.excludedAreasMasks", {
                masks: String(masks),
              })}
            </span>
          )}
          {!!(count("gap") + count("failed")) && (
            <span>
              <Icon name="stop" />
              {localize("windowCapture.gapsCountgapcountfailed", {
                countgapcountfailed: String(count("gap") + count("failed")),
              })}
            </span>
          )}
          {now?.remainingBytes != null && (
            <span>
              <Icon name="save" />
              {localize("windowCapture.spaceLeft")}
              {bytes(now.remainingBytes)}
            </span>
          )}
        </p>
      )}
      {now?.imageError && (
        <p role="alert">
          {localize("windowImages.stopped", { n: now.imageCount ?? 0 })}{" "}
          {now.imageError === "space" &&
            localize("windowCapture.over80OfRecordingStorageIsUsed")}
        </p>
      )}
      {now?.warning && (
        <p role="alert">
          {now.warning === "space_80"
            ? localize("windowCapture.over80OfRecordingStorageIsUsed")
            : localize("windowCapture.someScenesAreSkippedBecauseTheDevice")}
        </p>
      )}
      {!!tracks.length && (
        <ul className="windowList">
          {tracks.map((t) => (
            <li key={t.id} data-state={t.state}>
              <span role="status" aria-atomic="true">
                <Icon
                  name={
                    t.state === "recording"
                      ? "play"
                      : t.state === "paused" || t.state === "connecting"
                        ? "pause"
                        : "stop"
                  }
                />
                <span>
                  <b>{windowLabel(t)}</b> ·{" "}
                  {choices && t.state === "recording"
                    ? (t.video ?? now?.video)
                      ? localize("recordStart.recording")
                      : localize("recordStart.summaryImages")
                    : trackText(t)}
                  {t.reason && " · " + gapText(t.reason)}
                </span>
              </span>
              <small>
                {clock(t.startedAt)}
                {t.endedAt != null && " – " + clock(t.endedAt)}
                {" · "}
                {bytes(t.bytes)}
              </small>
              {choices &&
                run &&
                t.images &&
                t.video &&
                t.state === "recording" && (
                  <details>
                    <summary>{localize("recordStart.stopOne")}</summary>
                    {(["images", "video"] as const).map((output) => (
                      <button
                        key={output}
                        className="border"
                        disabled={stopping.includes(t.id)}
                        onClick={() =>
                          halt(t.id, () =>
                            media("media_stop", {
                              project: p.id,
                              run,
                              track: t.id,
                              output,
                              request: requestId(),
                            }),
                          )
                        }
                      >
                        <Icon name={output === "images" ? "screen" : "stop"} />
                        {output === "images"
                          ? localize("native.stopImages")
                          : localize("native.stopVideo")}
                      </button>
                    ))}
                  </details>
                )}
              {run && t.state !== "stopped" && t.state !== "failed" && (
                <button
                  className="border"
                  disabled={stopping.includes(t.id)}
                  onClick={() =>
                    halt(t.id, () =>
                      media("media_stop", {
                        project: p.id,
                        run,
                        track: t.id,
                        request: requestId(),
                      }),
                    )
                  }
                >
                  <Icon name="stop" />
                  {localize("windowCapture.stopWindowLabelt", {
                    windowLabelt: String(windowLabel(t)),
                  })}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {now?.render &&
        !["ready", "failed", "cancelled"].includes(now.render.state) && (
          <small role="status">
            {localize("windowCapture.makingTimelapse")} ·{" "}
            {Math.round(now.render.progress * 100)}%
          </small>
        )}
      {available && !session && (
        <small>
          {active
            ? localize("windowCapture.windowsCanTBeAddedWhilePaused")
            : localize("windowCapture.startFileRecordingToAddWindows")}
        </small>
      )}
      {available && session && full && (
        <small role="status">
          {localize("windowCapture.windowLimitReachedStopOneWindowBefore")}
        </small>
      )}
      {available && session && !full && live.length < tracks.length && (
        <small>
          {localize(
            "windowCapture.stoppedWindowsDoNotRestartAutomaticallyChoose",
          )}
        </small>
      )}
      <div className="actions">
        <button
          className="border"
          disabled={!available || !session || cannotChoose}
          onClick={choose}
        >
          <Icon name="plus" />
          {localize("windowCapture.addWindow")}
        </button>
        {run && (
          <button
            disabled={stopping.includes("run")}
            onClick={() =>
              halt("run", () =>
                media("media_stop", {
                  project: p.id,
                  run,
                  request: requestId(),
                }),
              )
            }
          >
            {choices
              ? localize("recordStart.stop")
              : live.length
                ? localize("windowCapture.keepRecordingFilesOnly")
                : localize("windowCapture.finishThisRecording")}
          </button>
        )}
        {!!live.length && !picked && emergencyButton}
      </div>
      {problem &&
        (problem === "cancelled" ? (
          <small role="status">{mediaMessage(problem)}</small>
        ) : (
          <div role="alert" ref={reason}>
            {mediaMessage(problem)}{" "}
            {available && session && (
              <button onClick={choose} disabled={cannotChoose}>
                {localize("windowCapture.chooseAgain")}
              </button>
            )}
          </div>
        ))}
      {picked && session && (!choices || outputs) && (
        <ConfirmWindow
          outputs={outputs}
          video={choices ? now?.addVideo : now?.video}
          picked={picked}
          adding={!!run}
          emergencyButton={emergencyButton}
          running={now?.mode}
          support={support}
          remaining={now?.remainingBytes}
          auto={now?.autoTimelapse}
          busy={busy}
          close={() => pick(undefined)}
          confirm={async (choice) => {
            if (Date.now() > picked.expiresAt) {
              pick(undefined);
              fail("expired");
              return;
            }
            const before = emergency.current;
            block(true);
            fail(undefined);
            try {
              const started = run
                ? await media("media_add", {
                    project: p.id,
                    run,
                    token: picked.token,
                    masks: choice.masks,
                    request: requestId(),
                  })
                : await media("media_start", {
                    project: p.id,
                    session: session.id,
                    token: picked.token,
                    consent: CONSENT,
                    ...choice,
                    request: requestId(),
                  });
              // If the host admitted a late start, stop only that new track.
              if (before !== emergency.current)
                await media("media_stop", {
                  project: p.id,
                  run: started.run,
                  track: started.track,
                  request: requestId(),
                });
            } catch (code) {
              if (
                alive.current &&
                !(before !== emergency.current && code === "stale")
              )
                fail(String(code));
            } finally {
              if (alive.current) {
                pick(undefined);
                block(false);
              }
              void reload();
            }
          }}
        />
      )}
    </section>
  );
}

type Choice = {
  mode: Mode;
  interval?: number;
  masks: Mask[];
  autoTimelapse: AutoTimelapse;
};

/** One chosen window, confirmed before any frame is kept. */
function ConfirmWindow({
  outputs,
  video,
  picked,
  adding,
  emergencyButton,
  running,
  support,
  remaining,
  auto,
  busy,
  close,
  confirm,
}: {
  outputs?: string;
  video?: boolean;
  picked: Picked;
  /** A run is going: its mode and timelapse setting stay as they are. */
  adding: boolean;
  emergencyButton: React.ReactNode;
  /** The mode of the run a window joins. */
  running?: Mode;
  support?: Support;
  remaining?: number;
  auto?: AutoTimelapse;
  busy: boolean;
  close: () => void;
  confirm: (choice: Choice) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const title = useId();
  const notice = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const modes = support?.modes.length ? support.modes : (["smart"] as Mode[]);
  const intervals = support?.intervals.length ? support.intervals : [2];
  const [mode, setMode] = useState<Mode>(
    modes.includes("smart") ? "smart" : modes[0],
  );
  const [interval, every] = useState(intervals.includes(2) ? 2 : intervals[0]);
  const [masks, setMasks] = useState<Mask[]>([]);
  const [timelapse, setTimelapse] = useState<AutoTimelapse>(
    auto ?? { enabled: true, seconds: 60 },
  );
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.showModal();
    // A keypress left over from the OS picker must not activate an action.
    heading.current?.focus({ preventScroll: true });
    return () => el.close();
  }, []);
  const names = presets();
  return (
    <dialog
      ref={dialog}
      className="deskDialog windowConfirm"
      aria-labelledby={title}
      aria-describedby={notice}
      // Once the start is sent it can't be called back, so the dialog stays
      // until the answer arrives rather than looking cancelled.
      onCancel={(e) => {
        e.preventDefault();
        if (!busy) close();
      }}
      // Escape closes only this dialog, not the screen around it.
      onKeyDown={(e) => {
        if (e.key === "Escape") e.stopPropagation();
      }}
    >
      <div className="spread">
        <h2 ref={heading} tabIndex={-1} id={title}>
          {outputs
            ? localize("recordStart.review")
            : localize("windowCapture.recordThisWindow")}
        </h2>
        <button
          aria-label={localize("windowCapture.close")}
          disabled={busy}
          onClick={close}
        >
          <Icon name="close" />
        </button>
      </div>
      <div className="captureNotice" id={notice} role="status">
        {busy
          ? localize(
              "windowCapture.connectingToTheWindowRecordingStatusAppears",
            )
          : outputs || localize("windowCapture.notRecordingYet")}
      </div>
      <div className="captureOptions">
        <p>
          <strong>{windowLabel(picked)}</strong>
        </p>
        {outputs ? (
          <p>{localize("recordStart.alert")}</p>
        ) : (
          <>
            <p>{localize("windowCapture.onlyTheChosenWindowIsRecordedOn")}</p>
            <p>
              <strong>
                {localize("windowCapture.ifYouOpenOtherDocumentsInThis")}
              </strong>
            </p>
            <p>
              {localize(
                "windowCapture.pausingOrStoppingRecordingStopsTheVideo",
              )}
            </p>
          </>
        )}
        {!adding && (
          <fieldset>
            <legend>{localize("windowCapture.recordingMode")}</legend>
            {modes.map((m) => (
              <label key={m}>
                <input
                  type="radio"
                  name="mode"
                  checked={mode === m}
                  onChange={() => setMode(m)}
                />{" "}
                {modeText(m)[0]} <small>{modeText(m)[1]}</small>
              </label>
            ))}
            {mode === "interval" && (
              <label>
                {localize("windowCapture.interval")}{" "}
                <select
                  value={interval}
                  onChange={(e) => every(Number(e.target.value))}
                >
                  {intervals.map((s) => (
                    <option key={s} value={s}>
                      {localize("windowCapture.oneEverySS", { s: String(s) })}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </fieldset>
        )}
        <fieldset>
          <legend>{localize("windowCapture.areasToLeaveOut")}</legend>
          <div className="maskPreview" aria-hidden="true">
            {masks.map((m, i) => (
              <i
                key={i}
                style={{
                  left: m.x * 100 + "%",
                  top: m.y * 100 + "%",
                  width: m.w * 100 + "%",
                  height: m.h * 100 + "%",
                }}
              />
            ))}
          </div>
          {names.map(([name, mask]) => {
            const on = masks.some(
              (m) => JSON.stringify(m) === JSON.stringify(mask),
            );
            return (
              <label key={name}>
                <input
                  type="checkbox"
                  checked={on}
                  onChange={() =>
                    setMasks((v) =>
                      on
                        ? v.filter(
                            (m) => JSON.stringify(m) !== JSON.stringify(mask),
                          )
                        : [...v, mask],
                    )
                  }
                />{" "}
                {name}
              </label>
            );
          })}
          <small>
            {localize("windowCapture.coveredAreasAreRemovedBeforeSavingAnd")}
          </small>
        </fieldset>
        {video !== false && (
          <p>
            {localize("windowCapture.estimatedStorage")}
            {localize("windowCapture.about")}
            {bytes(hourlyBytes(adding ? (running ?? mode) : mode, interval))}
            {localize("affix.perHour")}
            {remaining != null && (
              <>
                {" · "}
                {localize("windowCapture.spaceLeft2")}
                {bytes(remaining)}
              </>
            )}
          </p>
        )}
        {!adding && (
          <fieldset>
            <legend>{localize("windowCapture.timelapse")}</legend>
            <label>
              <input
                type="checkbox"
                checked={timelapse.enabled}
                onChange={(e) =>
                  setTimelapse((v) => ({ ...v, enabled: e.target.checked }))
                }
              />{" "}
              {localize("windowCapture.makeAutomaticallyAfterStopping")} ·{" "}
              {localize("windowCapture.secondsS", {
                seconds: String(timelapse.seconds),
              })}
            </label>
            <label>
              {localize("windowCapture.length")}{" "}
              <select
                value={timelapse.seconds}
                disabled={!timelapse.enabled}
                onChange={(e) =>
                  setTimelapse((v) => ({
                    ...v,
                    seconds: Number(e.target.value),
                  }))
                }
              >
                {LENGTHS.map((s) => (
                  <option key={s} value={s}>
                    {localize("windowCapture.sS", { s: String(s) })}
                  </option>
                ))}
              </select>
            </label>
          </fieldset>
        )}
      </div>
      <div className="actions">
        <button disabled={busy} onClick={close}>
          {localize("windowCapture.cancel")}
        </button>
        <button
          className="solid captureStart"
          disabled={busy}
          onClick={() =>
            confirm({
              mode,
              interval: mode === "interval" ? interval : undefined,
              masks,
              autoTimelapse: timelapse,
            })
          }
        >
          <Icon name="play" />
          {outputs
            ? localize("windowCapture.addWindow")
            : localize("windowCapture.startRecordingChosenWindow")}
        </button>
        {(busy || adding) && emergencyButton}
      </div>
    </dialog>
  );
}
