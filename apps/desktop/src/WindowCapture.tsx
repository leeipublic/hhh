// Window recording for the current project, next to its file recording.
// The native side decides every state shown here; this screen never guesses
// whether a window is recording. Stops call the host directly so a running
// command can never hold them back.
import { useEffect, useId, useRef, useState } from "react";
import { tr } from "./i18n.js";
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
    connecting: tr("연결 중", "Connecting"),
    recording: tr("녹화 중", "Recording"),
    paused: tr("일시정지", "Paused"),
    gap: tr("공백", "Gap"),
    stopped: tr("중지됨", "Stopped"),
    failed: tr("중단됨", "Failed"),
  })[t.state];

const modeText = (mode: Mode) =>
  ({
    smart: [
      tr("스마트 (권장)", "Smart (recommended)"),
      tr(
        "화면이 바뀔 때만 장면을 보관해요.",
        "Keeps a scene only when the window changes.",
      ),
    ],
    interval: [
      tr("간격", "Interval"),
      tr("정한 간격마다 한 장씩 보관해요.", "Keeps one scene per interval."),
    ],
    normal: [
      tr("일반 영상", "Video"),
      tr(
        "연속 영상으로 보관해요. 저장 공간을 가장 많이 써요.",
        "Keeps continuous video. Uses the most storage.",
      ),
    ],
  })[mode];

/** Ready-made areas to leave out, as fractions of the window. */
const presets = (): [string, Mask][] => [
  [
    tr("위쪽 띠 (메뉴·탭)", "Top strip (menus, tabs)"),
    { x: 0, y: 0, w: 1, h: 0.1 },
  ],
  [tr("아래쪽 띠", "Bottom strip"), { x: 0, y: 0.9, w: 1, h: 0.1 }],
  [tr("왼쪽 패널", "Left panel"), { x: 0, y: 0, w: 0.25, h: 1 }],
  [tr("오른쪽 패널", "Right panel"), { x: 0.75, y: 0, w: 0.25, h: 1 }],
];

export function WindowCapture({
  p,
  active,
  status,
}: {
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
  // A pause or another session discards the chosen window: the person
  // picks and confirms again, and the dialog never comes back by itself.
  useEffect(() => pick(undefined), [session?.id]);
  if (!now && !support?.built) return null;
  const available = !!support?.available;
  const tracks = now?.tracks ?? [];
  const live = tracks.filter(
    (t) => t.state !== "stopped" && t.state !== "failed",
  );
  const run = now?.run;
  const full = live.length >= (support?.maxWindows ?? 0);
  const reload = () =>
    media("media_status", { project: p.id }).then(
      (v) => alive.current && v && setFresh(v),
      () => {},
    );
  async function choose() {
    if (!session) return;
    const before = emergency.current;
    block(true);
    fail(undefined);
    try {
      const v = await media("media_pick", {
        project: p.id,
        session: session.id,
        scopeRevision: p.scopeRevision ?? 0,
        request: requestId(),
      });
      if (alive.current && before === emergency.current) pick(v);
    } catch (code) {
      if (alive.current) fail(String(code));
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
  const emergencyButton = (
    <button
      className="solid"
      disabled={stopping.includes("all")}
      onClick={() => {
        emergency.current++;
        pick(undefined);
        void halt("all", () => media("media_stop_all", {}));
      }}
    >
      <Icon name="stop" />
      {tr("모든 창 녹화 즉시 정지", "Stop all window recording now")}
    </button>
  );
  const masks = live.reduce((n, t) => n + (t.masks ?? 0), 0);
  return (
    <section className="windowCapture" aria-labelledby={heading}>
      <div className="spread">
        <strong id={heading}>{tr("선택한 창 녹화", "Window recording")}</strong>
        <small>
          {recording
            ? tr(
                `창 ${recording}개 녹화 중`,
                `Recording ${recording} ${recording === 1 ? "window" : "windows"}`,
              )
            : connecting
              ? tr("연결 중", "Connecting")
              : live.length
                ? tr("현재 녹화 중인 창 없음", "No windows recording right now")
                : tr("꺼짐", "Off")}
        </small>
      </div>
      <small>
        {tr(
          "파일 기록과 별도로, 직접 고른 창만 소리 없이 녹화해요. 앱 기록이나 중간 이미지 보관을 켜도 창 녹화는 켜지지 않아요.",
          "Separately from file recording, only windows you choose are recorded, without sound. Turning on app recording or image keeping does not turn this on.",
        )}
      </small>
      {support && !available && (
        <p className="mediaNote" role="status">
          <Icon name="lock" />
          {support.reason === "unsupported"
            ? tr(
                "이 기기에서는 창 녹화를 사용할 수 없어요. 파일 기록은 별도로 사용할 수 있어요.",
                "Window recording is unavailable on this device. You can still record files.",
              )
            : mediaMessage(support.reason ?? "unsupported")}
        </p>
      )}
      {!!tracks.length && (
        <p className="mediaCounts">
          <span>
            <Icon name="play" />
            {tr(`녹화 ${recording}`, `Recording ${recording}`)}
          </span>
          {!!connecting && (
            <span>
              {tr(`연결 중 ${connecting}`, `Connecting ${connecting}`)}
            </span>
          )}
          {!!count("paused") && (
            <span>
              <Icon name="pause" />
              {tr(`일시정지 ${count("paused")}`, `Paused ${count("paused")}`)}
            </span>
          )}
          {!!masks && (
            <span>
              <Icon name="lock" />
              {tr(`제외 영역 ${masks}`, `Excluded areas ${masks}`)}
            </span>
          )}
          {!!(count("gap") + count("failed")) && (
            <span>
              <Icon name="stop" />
              {tr(
                `공백 ${count("gap") + count("failed")}`,
                `Gaps ${count("gap") + count("failed")}`,
              )}
            </span>
          )}
          {now?.remainingBytes != null && (
            <span>
              <Icon name="save" />
              {tr("남은 공간 ", "Space left ")}
              {bytes(now.remainingBytes)}
            </span>
          )}
        </p>
      )}
      {now?.warning && (
        <p role="alert">
          {now.warning === "space_80"
            ? tr(
                "녹화 저장 공간의 80% 이상을 사용했어요. 한도에 닿으면 영상만 멈추고 파일 기록은 계속돼요.",
                "Over 80% of recording storage is used. At the limit only video stops; file recording continues.",
              )
            : tr(
                "기기 부하가 높아 일부 장면을 건너뛰고 있어요. 녹화할 창 수를 줄이거나 창 크기를 줄여 보세요. 파일 기록은 계속돼요.",
                "Some scenes are skipped because the device is busy. Try recording fewer or smaller windows. File recording continues.",
              )}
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
                  <b>{t.alias}</b> · {trackText(t)}
                  {t.reason && " · " + gapText(t.reason)}
                </span>
              </span>
              <small>
                {clock(t.startedAt)}
                {t.endedAt != null && " – " + clock(t.endedAt)}
                {" · "}
                {bytes(t.bytes)}
              </small>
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
                  {tr(`${t.alias} 중지`, `Stop ${t.alias}`)}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {now?.render &&
        !["ready", "failed", "cancelled"].includes(now.render.state) && (
          <small role="status">
            {tr("타임랩스 만드는 중", "Making timelapse")} ·{" "}
            {Math.round(now.render.progress * 100)}%
          </small>
        )}
      {available && !session && (
        <small>
          {active
            ? tr(
                "일시정지 중에는 창을 추가할 수 없어요. 재개한 뒤 다시 확인하고 시작해요.",
                "Windows can’t be added while paused. Resume, then confirm again.",
              )
            : tr(
                "파일 기록을 시작하면 창을 추가할 수 있어요.",
                "Start file recording to add windows.",
              )}
        </small>
      )}
      {available && session && full && (
        <small role="status">
          {tr(
            "최대 창 수에 도달했어요. 다른 창을 추가하려면 먼저 한 창을 중지하세요.",
            "Window limit reached. Stop one window before adding another.",
          )}
        </small>
      )}
      {available && session && !full && live.length < tracks.length && (
        <small>
          {tr(
            "중지된 창은 자동으로 녹화되지 않아요. 다시 녹화하려면 창을 다시 선택하고 확인하세요.",
            "Stopped windows do not restart automatically. Choose and confirm the window again to record it.",
          )}
        </small>
      )}
      <div className="actions">
        <button
          className="border"
          disabled={!available || !session || busy || full}
          onClick={choose}
        >
          <Icon name="plus" />
          {tr("창 추가", "Add window")}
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
            {live.length
              ? tr("파일 기록만 계속", "Keep recording files only")
              : tr("이번 창 녹화 마치기", "Finish this recording")}
          </button>
        )}
        {!!live.length && !picked && emergencyButton}
      </div>
      {problem &&
        (problem === "cancelled" ? (
          <small role="status">{mediaMessage(problem)}</small>
        ) : (
          <div role="alert">
            {mediaMessage(problem)}{" "}
            {available && session && (
              <button onClick={choose} disabled={busy || full}>
                {tr("다시 선택", "Choose again")}
              </button>
            )}
          </div>
        ))}
      {picked && session && (
        <ConfirmWindow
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
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  const names = presets();
  return (
    <dialog
      ref={dialog}
      className="deskDialog windowConfirm"
      aria-labelledby={title}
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
        <h2 id={title}>{tr("이 창을 녹화할까요?", "Record this window?")}</h2>
        <button
          aria-label={tr("닫기", "Close")}
          disabled={busy}
          onClick={close}
        >
          <Icon name="close" />
        </button>
      </div>
      <p>
        <strong>{picked.alias}</strong>
      </p>
      <p>
        {tr(
          "고른 창의 화면만 소리 없이 이 기기에 녹화해요. 다른 창과 화면 전체는 녹화하지 않아요.",
          "Only the chosen window is recorded on this device, without sound. Other windows and the full screen are not recorded.",
        )}
      </p>
      <p>
        <strong>
          {tr(
            "이 창에서 다른 문서를 열면 그 내용도 함께 녹화돼요. 창을 고른다고 문서별로 보호되지는 않아요.",
            "If you open other documents in this window, they are recorded too. Choosing a window doesn’t protect individual documents.",
          )}
        </strong>
      </p>
      <p>
        {tr(
          "기록을 멈추거나 일시정지하면 녹화도 바로 멈춰요. 다시 녹화하려면 창을 다시 고르고 확인해야 해요.",
          "Pausing or stopping recording stops the video at once. To record again, choose and confirm the window again.",
        )}
      </p>
      {!adding && (
        <fieldset>
          <legend>{tr("녹화 방식", "Recording mode")}</legend>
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
              {tr("간격", "Interval")}{" "}
              <select
                value={interval}
                onChange={(e) => every(Number(e.target.value))}
              >
                {intervals.map((s) => (
                  <option key={s} value={s}>
                    {tr(`${s}초마다 한 장`, `One every ${s} s`)}
                  </option>
                ))}
              </select>
            </label>
          )}
        </fieldset>
      )}
      <fieldset>
        <legend>{tr("제외할 부분", "Areas to leave out")}</legend>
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
          {tr(
            "가린 부분은 저장 전에 지워져요. 창 크기가 바뀌어도 같은 비율로 가려요.",
            "Covered areas are removed before saving and keep their proportions when the window is resized.",
          )}
        </small>
      </fieldset>
      <p>
        {tr("예상 저장량 ", "Estimated storage ")}
        {tr("시간당 약 ", "about ")}
        {bytes(hourlyBytes(adding ? (running ?? mode) : mode, interval))}
        {tr("", " per hour")}
        {remaining != null && (
          <>
            {" · "}
            {tr("남은 공간 ", "space left ")}
            {bytes(remaining)}
          </>
        )}
      </p>
      {!adding && (
        <fieldset>
          <legend>{tr("타임랩스", "Timelapse")}</legend>
          <label>
            <input
              type="checkbox"
              checked={timelapse.enabled}
              onChange={(e) =>
                setTimelapse((v) => ({ ...v, enabled: e.target.checked }))
              }
            />{" "}
            {tr("종료 후 자동 생성", "Make automatically after stopping")} ·{" "}
            {tr(`${timelapse.seconds}초`, `${timelapse.seconds} s`)}
          </label>
          <label>
            {tr("길이", "Length")}{" "}
            <select
              value={timelapse.seconds}
              disabled={!timelapse.enabled}
              onChange={(e) =>
                setTimelapse((v) => ({ ...v, seconds: Number(e.target.value) }))
              }
            >
              {LENGTHS.map((s) => (
                <option key={s} value={s}>
                  {tr(`${s}초`, `${s} s`)}
                </option>
              ))}
            </select>
          </label>
        </fieldset>
      )}
      {busy && (
        <p role="status">
          {tr(
            "창에 연결하고 있어요. 첫 장면을 확인하면 녹화 상태가 표시돼요.",
            "Connecting to the window. Recording status appears after the first frame.",
          )}
        </p>
      )}
      <div className="actions">
        <button disabled={busy} onClick={close}>
          {tr("취소", "Cancel")}
        </button>
        <button
          className="solid"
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
          {tr("선택한 창 녹화 시작", "Start recording chosen window")}
        </button>
        {(busy || adding) && emergencyButton}
      </div>
    </dialog>
  );
}
