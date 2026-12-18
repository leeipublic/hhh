import { tr } from "./i18n.js";
import { useEffect, useId, useRef, useState } from "react";
import s from "./work.module.css";
import { Icon } from "./Icons";
import type { Mode, Status, Choice } from "./log";
import { modeLabel, unavailableReason } from "./recordingChoice";
import { useText } from "./slots";
export type { Choice } from "./log";
export function TrialNotice() {
  return (
    <small>
      {tr(
        "앱 기록은 시험 기능입니다. 잠금, 절전, 빠른 창 전환 중에는 일부 시간이 누락될 수 있어요.",
        "App recording is experimental. Some time may be missed during lock, sleep or quick window switches.",
      )}
    </small>
  );
}
export function RecordingSettings({
  status,
  set,
}: {
  status: Status;
  set: (mode: Mode) => void;
}) {
  const note = useId();
  const reason = unavailableReason(status);
  return (
    <fieldset className={s.recordModes}>
      <legend>{tr("실행 중인 앱 함께 기록하기", "Record running apps")}</legend>
      {reason && (
        <small role="status" id={note}>
          {reason}{" "}
          {tr(
            "지금은 어떤 선택이든 파일만 기록해요. 선택은 저장해 두었다가 앱 기록을 쓸 수 있는 빌드에서 적용해요.",
            "Only files are recorded for now, whatever you choose. Your choice is kept for a build that can record apps.",
          )}
        </small>
      )}
      {(["ask", "always", "never"] as const).map((mode) => (
        <label key={mode}>
          <input
            type="radio"
            value={mode}
            name="appMode"
            checked={status.mode === mode}
            aria-describedby={reason ? note : undefined}
            onChange={() => set(mode)}
          />
          {modeLabel(mode)}
        </label>
      ))}
      <small>
        {tr(
          "앱 기록에는 실행 시간과 최근 입력으로 추정한 조작 시간이 포함돼요. 바꾼 선택은 대기 중인 시작과 다음 시작·재개에 적용돼요. 재개할 때 '매번 물어보기'는 그 세션의 이전 선택을 따라요. '기록하지 않기'는 진행 중인 앱 기록도 바로 멈춰요. 앱 기록은 색인이 끝난 뒤 시작돼요.",
          "App records include runtime and estimated interaction time based on recent input. A new choice applies to pending starts and the next start or resume. On resume, 'Ask every time' keeps the session's earlier answer. 'Never record apps' also stops app recording in progress right away. App recording begins once indexing finishes.",
        )}
      </small>
      {status.localTrial && <TrialNotice />}
    </fieldset>
  );
}
export function AskApps({
  choose,
  trial,
  targets,
  busy,
}: {
  trial?: boolean;
  // The answer buttons wait while another command runs.
  busy?: boolean;
  // Project names when one answer starts several projects.
  targets?: string[];
  choose: (choice?: Choice) => void;
}) {
  const wording = useText();
  const dialog = useRef<HTMLDialogElement>(null);
  const [remember, set] = useState(false);
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  return (
    <dialog
      ref={dialog}
      className="deskDialog"
      aria-labelledby="ask-apps"
      onCancel={() => choose()}
      // Escape closes only this dialog, not the drawer or list around it.
      onKeyDown={(e) => {
        if (e.key === "Escape") e.stopPropagation();
      }}
    >
      <div className="spread">
        <h2 id="ask-apps">
          {tr("열려 있는 앱도 기록할까요?", "Record open apps too?")}
        </h2>
        <button aria-label={tr("닫기", "Close")} onClick={() => choose()}>
          <Icon name="close" />
        </button>
      </div>
      {targets && (
        <p>
          <strong>{targets.join(", ")}</strong>
        </p>
      )}
      <p>
        {tr(
          "파일 기록과 함께 개인용 앱을 포함해 감지한 앱 이름과 열려 있던 시간, 화면 맨 앞에 있던 시간과 최근 입력으로 추정한 조작 시간을 이 기기에 저장해요.",
          "This device stores the names of detected apps, including personal apps, along with runtime, foreground time and interaction time estimated from recent input.",
        )}
      </p>
      <p>
        {wording(
          "recording.apps",
          "화면과 창 제목, 입력한 내용은 수집하지 않아요.",
          "Screens, window titles and input contents are never collected.",
        )}
      </p>
      {trial && <TrialNotice />}
      <label>
        <input
          type="checkbox"
          checked={remember}
          onChange={(e) => set(e.target.checked)}
        />{" "}
        {tr("다음에도 이 선택 사용하기", "Remember my choice")}
      </label>
      <div className="actions">
        <button onClick={() => choose()}>{tr("취소", "Cancel")}</button>
        <button
          className="border"
          disabled={busy}
          onClick={() => choose({ enabled: false, remember })}
        >
          {tr("파일만 기록", "Record files only")}
        </button>
        <button
          className="solid"
          disabled={busy}
          onClick={() => choose({ enabled: true, remember })}
        >
          {tr("파일과 앱 기록", "Record files and apps")}
        </button>
      </div>
    </dialog>
  );
}
