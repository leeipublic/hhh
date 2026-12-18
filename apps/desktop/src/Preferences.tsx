import { aboutLabel } from "./editionText";
import { tr } from "./i18n.js";
import { Language } from "./Language";
import { useState, useEffect, useRef } from "react";
import { Icon } from "./Icons";
import { ActivitySupport, Help } from "./RunningApps";
import { RecordingSettings } from "./RecordingSettings";
import { HistoryStorage } from "./HistoryStorage";
import type { Snapshot, Project } from "./log";
import type { Journal } from "./Journal";
import { useSlots, useText } from "./slots";
export function Preferences({
  scopePage,
  privacy,
  journal: j,
  act,
  data,
  current: p,
  offline,
  busy,
  value,
  onChange,
  close,
  error,
}: {
  scopePage: boolean;
  privacy?: boolean;
  journal: Journal;
  act: (name: string, args: Record<string, unknown>) => void;
  data: Snapshot;
  current?: Project;
  offline: boolean;
  busy: boolean;
  value: string;
  onChange: (v: string) => void;
  close: () => void;
  error: string;
}) {
  const el = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const d = el.current!;
    d.showModal();
    return () => {
      d.close();
      document
        .querySelector<HTMLElement>(".identity")
        ?.focus({ preventScroll: true });
    };
  }, []);
  const [page, set] = useState(scopePage ? 1 : privacy ? 3 : 0);
  const added = useSlots().preferencePages?.(data) ?? [];
  const about = 5 + added.length;
  const wording = useText();
  const pref = j.settings;
  const save = (v: Partial<typeof pref>) =>
    act("work_action", {
      id: "",
      kind: "settings",
      settings: { ...pref, ...v },
    });
  const [minutes, edit] = useState(String(pref.minutes));
  useEffect(() => edit(String(pref.minutes)), [pref.minutes]);
  const names = [
    tr("일반", "General"),
    tr("작업 기록", "Work log"),
    tr("앱 활동", "App activity"),
    tr("개인정보", "Privacy"),
    tr("저장 공간", "Storage"),
    ...added.map(({ label: [ko, en] }) => tr(ko, en)),
    tr("앱 정보", "About"),
  ];
  return (
    <dialog
      className="deskDialog preferences"
      aria-label={tr("기록 설정", "Recording settings")}
      onCancel={close}
      ref={el}
    >
      <div className="spread">
        <h2>{tr("설정", "Settings")}</h2>
        <button aria-label={tr("설정 닫기", "Close settings")} onClick={close}>
          <Icon name="close" />
        </button>
      </div>
      <div className="preflayout">
        <nav
          className="pinned"
          aria-label={tr("설정 항목", "Settings categories")}
        >
          {names.map((n, i) => (
            <button
              key={i}
              aria-current={i === page ? "page" : undefined}
              onClick={() => set(i)}
            >
              <Icon
                name={
                  (
                    [
                      "settings",
                      "history",
                      "tile",
                      "lock",
                      "folder",
                      ...added.map(({ icon }) => icon),
                      "studio",
                    ] as const
                  )[i]
                }
              />
              {n}
            </button>
          ))}
        </nav>
        <div className="prefBody">
          <h3>{names[page]}</h3>
          {page === 0 && (
            <>
              <Language />
              <label>
                <input
                  type="checkbox"
                  checked={data.autostart}
                  disabled={busy}
                  onChange={(e) =>
                    act("set_autostart", { enabled: e.target.checked })
                  }
                />
                {tr("로그인할 때 실행", "Launch at sign-in")}
              </label>
              <button className="border" onClick={() => set(1)}>
                {tr("자동 일시정지 설정", "Auto-pause settings")}{" "}
                <Icon name="arrow" />
              </button>
            </>
          )}
          {page === 1 && (
            <>
              <div className="helpLine">
                <label>
                  <input
                    type="checkbox"
                    checked={pref.enabled}
                    disabled={busy || !j.supported}
                    onChange={(e) => save({ enabled: e.target.checked })}
                  />
                  {tr("자동 일시정지", "Auto-pause")}
                </label>
                <Help label={tr("자동 일시정지", "Auto-pause")}>
                  {tr(
                    "컴퓨터에서 마지막 입력 후 지난 시간만 확인해요. 입력 내용과 마우스 위치는 저장하지 않아요. 직접 멈춘 기록은 재개를 눌러야 해요.",
                    "Only the time since your last input is checked. Keystrokes and pointer positions are never saved. Press Resume after pausing manually.",
                  )}
                </Help>
              </div>
              {!j.supported && (
                <small>
                  {tr(
                    "이 기기에서 활동을 확인할 수 없어요.",
                    "Activity unavailable on this device.",
                  )}
                </small>
              )}
              <form
                className="minutes"
                onSubmit={(e) => {
                  e.preventDefault();
                  save({ minutes: Number(minutes) });
                }}
              >
                <label>
                  {tr("입력이 없을 때", "Pause after")}{" "}
                  <input
                    aria-label={tr("대기 시간", "Idle time")}
                    type="number"
                    min="1"
                    max="1440"
                    required
                    value={minutes}
                    onChange={(e) => edit(e.target.value)}
                  />
                  {tr("분 후", " min idle")}
                </label>
                <div className="actions">
                  {[1, 3, 5, 10, 15, 30].map((n) => (
                    <button
                      key={n}
                      type="button"
                      disabled={busy}
                      aria-pressed={pref.minutes === n}
                      onClick={() => save({ minutes: n })}
                    >
                      {n}
                      {tr("분", " min")}
                    </button>
                  ))}
                  {minutes !== String(pref.minutes) && (
                    <button disabled={busy} className="solid">
                      {tr("적용", "Apply")}
                    </button>
                  )}
                </div>
              </form>
              <label>
                <input
                  type="checkbox"
                  checked={pref.resume}
                  disabled={busy || !pref.enabled}
                  onChange={(e) => save({ resume: e.target.checked })}
                />
                {tr(
                  "활동이 감지되면 자동 재개",
                  "Resume when activity is detected",
                )}
              </label>
              {p && !j.active[p.id] && (
                <details>
                  <summary>
                    {p.name}{" "}
                    {tr("· 기록에서 제외할 경로", "· Paths to exclude")}
                  </summary>
                  <textarea
                    aria-label={tr("제외 경로 추가", "Add exclusions")}
                    rows={3}
                    value={value}
                    onChange={(e) => onChange(e.target.value)}
                  />
                  <small>
                    {tr(
                      "한 줄에 하나씩 입력하세요. 기록을 시작하면 기존 제외 목록에 추가되며 해제할 수 없어요.",
                      "Enter one path per line. Exclusions become permanent when recording starts.",
                    )}
                  </small>
                </details>
              )}
            </>
          )}
          {page === 2 && (
            <>
              {data.appRecording && (
                <RecordingSettings
                  status={data.appRecording}
                  set={(mode) => act("set_app_recording_preference", { mode })}
                />
              )}
              <div className="legacy">
                <ActivitySupport compact offline={offline} />
              </div>
            </>
          )}
          {page === 3 && (
            <>
              <p>
                {wording(
                  "preferences.privacy",
                  "작업 기록은 이 기기에만 저장돼요.",
                  "Records stay on this device.",
                )}
              </p>
              <button className="border" onClick={() => set(2)}>
                {tr("앱 기록 허용 관리", "Manage app permissions")}{" "}
                <Icon name="arrow" />
              </button>
            </>
          )}
          {page === 4 &&
            (p && !offline ? (
              <>
                <b>{p.name}</b>
                <small>
                  {tr(
                    "이력 파일의 저장과 백업 상태를 확인해요.",
                    "Check history storage and backup status.",
                  )}
                </small>
                <div className="legacy">
                  <HistoryStorage compact id={p.id} />
                </div>
              </>
            ) : (
              <small>
                {tr("프로젝트 연결이 필요해요.", "Connect a project first.")}
              </small>
            ))}
          {added.map(
            ({ Page }, i) => page === 5 + i && <Page key={i} data={data} />,
          )}
          {page === about && (
            <>
              <span className="logo" role="img" aria-label="hhh." />
              <small>{aboutLabel()}</small>
            </>
          )}
          {error && <p role="alert">{error}</p>}
        </div>
      </div>
    </dialog>
  );
}
