import { tr } from "./i18n.js";
import { useEffect, useRef, useState } from "react";
import s from "./work.module.css";
import { Icon } from "./Icons";
import type { Mode, Status, Choice } from "./log";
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
  return (
    <fieldset className={s.recordModes}>
      <legend>{tr("실행 중인 앱 함께 기록하기", "Record running apps")}</legend>
      {(["ask", "always", "never"] as const).map((mode, i) => (
        <label key={mode}>
          <input
            type="radio"
            value={mode}
            name="appMode"
            checked={status.mode === mode}
            onChange={() => set(mode)}
          />
          {
            [
              tr("매번 물어보기", "Ask every time"),
              tr("항상 함께 기록하기", "Always include apps"),
              tr("기록하지 않기", "Never record apps"),
            ][i]
          }
        </label>
      ))}
      <small>
        {tr(
          "앱 기록에는 실행 시간과 최근 입력으로 추정한 조작 시간이 포함돼요. 다음 세션부터 적용돼요.",
          "App records include runtime and estimated interaction time based on recent input. Applies from the next session.",
        )}
      </small>
      {status.localTrial && <TrialNotice />}
      {!status.available && (
        <small>
          {tr(
            "현재는 파일만 기록해요. 선택은 저장되며 앱 기록을 지원하는 환경에서 적용돼요.",
            "Only files are recorded here. Your choice is saved for sessions where app recording is supported.",
          )}
        </small>
      )}
    </fieldset>
  );
}
export function AskApps({
  choose,
  trial,
}: {
  trial?: boolean;
  choose: (choice?: Choice) => void;
}) {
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
    >
      <div className="spread">
        <h2 id="ask-apps">
          {tr("열려 있는 앱도 기록할까요?", "Record open apps too?")}
        </h2>
        <button aria-label={tr("닫기", "Close")} onClick={() => choose()}>
          <Icon name="close" />
        </button>
      </div>
      <p>
        {tr(
          "파일 기록과 함께 개인용 앱을 포함해 감지한 앱 이름과 열려 있던 시간, 화면 맨 앞에 있던 시간과 최근 입력으로 추정한 조작 시간을 이 기기에 저장해요.",
          "This device stores the names of detected apps, including personal apps, along with runtime, foreground time and interaction time estimated from recent input.",
        )}
      </p>
      <p>
        {tr(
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
          onClick={() => choose({ enabled: false, remember })}
        >
          {tr("파일만 기록", "Record files only")}
        </button>
        <button
          className="solid"
          onClick={() => choose({ enabled: true, remember })}
        >
          {tr("파일과 앱 기록", "Record files and apps")}
        </button>
      </div>
    </dialog>
  );
}
