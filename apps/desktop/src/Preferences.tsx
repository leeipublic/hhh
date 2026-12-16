import { useState, useEffect, useRef } from "react";
import { Icon } from "./Icons";
import { ActivitySupport, Help } from "./RunningApps";
import { RecordingSettings } from "./RecordingSettings";
import { HistoryStorage } from "./HistoryStorage";
import type { Snapshot, Project } from "./log";
import type { Journal } from "./Journal";
export function Preferences({
  scopePage,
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
  const [page, set] = useState(scopePage ? 1 : 0);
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
    "일반",
    "작업 기록",
    "앱 활동",
    "개인정보",
    "저장 공간",
    "앱 정보",
  ];
  return (
    <dialog
      className="deskDialog preferences"
      aria-label="기록 설정"
      onCancel={close}
      ref={el}
    >
      <div className="spread">
        <h2>설정</h2>
        <button aria-label="설정 닫기" onClick={close}>
          <Icon name="close" />
        </button>
      </div>
      <div className="preflayout">
        <nav className="pinned" aria-label="설정 항목">
          {names.map((n, i) => (
            <button
              key={n}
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
              <label>
                <input
                  type="checkbox"
                  checked={data.autostart}
                  disabled={busy}
                  onChange={(e) =>
                    act("set_autostart", { enabled: e.target.checked })
                  }
                />
                로그인할 때 실행
              </label>
              <button className="border" onClick={() => set(1)}>
                자동 일시정지 설정 <Icon name="arrow" />
              </button>
            </>
          )}
          {page === 1 && (
            <>
              <div className="spread">
                <label>
                  <input
                    type="checkbox"
                    checked={pref.enabled}
                    disabled={busy || !j.supported}
                    onChange={(e) => save({ enabled: e.target.checked })}
                  />
                  자동 일시정지
                </label>
                <Help label="자동 일시정지">
                  컴퓨터에서 마지막 입력 후 지난 시간만 확인해요. 입력 내용과
                  마우스 위치는 저장하지 않아요. 직접 멈춘 기록은 재개를 눌러야
                  해요.
                </Help>
              </div>
              {!j.supported && (
                <small>이 기기에서 활동을 확인할 수 없어요.</small>
              )}
              <form
                className="minutes"
                onSubmit={(e) => {
                  e.preventDefault();
                  save({ minutes: Number(minutes) });
                }}
              >
                <label>
                  입력이 없을 때{" "}
                  <input
                    aria-label="대기 시간"
                    type="number"
                    min="1"
                    max="1440"
                    required
                    value={minutes}
                    onChange={(e) => edit(e.target.value)}
                  />
                  분 후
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
                      {n}분
                    </button>
                  ))}
                  {minutes !== String(pref.minutes) && (
                    <button disabled={busy} className="solid">
                      적용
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
                활동이 감지되면 자동 재개
              </label>
              {p && !j.active[p.id] && (
                <details>
                  <summary>{p.name} · 기록에서 제외할 경로</summary>
                  <textarea
                    aria-label="제외 경로 추가"
                    rows={3}
                    value={value}
                    onChange={(e) => onChange(e.target.value)}
                  />
                  <small>
                    한 줄에 하나씩 입력하세요. 기록을 시작하면 기존 제외 목록에
                    추가되며 해제할 수 없어요.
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
              <p>작업 기록은 이 기기에만 저장돼요.</p>
              <button className="border" onClick={() => set(2)}>
                앱 기록 허용 관리 <Icon name="arrow" />
              </button>
            </>
          )}
          {page === 4 &&
            (p && !offline ? (
              <>
                <b>{p.name}</b>
                <small>이력 파일의 저장과 백업 상태를 확인해요.</small>
                <div className="legacy">
                  <HistoryStorage compact id={p.id} />
                </div>
              </>
            ) : (
              <small>프로젝트 연결이 필요해요.</small>
            ))}
          {page === 5 && (
            <>
              <b className="logo">hhh</b>
              <small>오프라인 · v0.1.0</small>
            </>
          )}
          {error && <p role="alert">{error}</p>}
        </div>
      </div>
    </dialog>
  );
}
