import { t as localize } from "./i18n.js";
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
      {localize("recordingSettings.appRecordingIsExperimentalSomeTimeMay")}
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
      <legend>{localize("recordingSettings.recordRunningApps")}</legend>
      {reason && (
        <small role="status" id={note}>
          {reason}{" "}
          {localize("recordingSettings.onlyFilesAreRecordedForNowWhatever")}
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
        {localize(
          "recordingSettings.appRecordsIncludeRuntimeAndEstimatedInteraction",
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
        <h2 id="ask-apps">{localize("recordingSettings.recordOpenAppsToo")}</h2>
        <button
          aria-label={localize("recordingSettings.close")}
          onClick={() => choose()}
        >
          <Icon name="close" />
        </button>
      </div>
      {targets && (
        <p>
          <strong>{targets.join(", ")}</strong>
        </p>
      )}
      <p>{localize("recordingSettings.thisDeviceStoresTheNamesOfDetected")}</p>
      <p>{wording("recording.apps")}</p>
      {trial && <TrialNotice />}
      <label>
        <input
          type="checkbox"
          checked={remember}
          onChange={(e) => set(e.target.checked)}
        />{" "}
        {localize("recordingSettings.rememberMyChoice")}
      </label>
      <div className="actions">
        <button onClick={() => choose()}>
          {localize("recordingSettings.cancel")}
        </button>
        <button
          className="border"
          disabled={busy}
          onClick={() => choose({ enabled: false, remember })}
        >
          {localize("recordingSettings.recordFilesOnly")}
        </button>
        <button
          className="solid"
          disabled={busy}
          onClick={() => choose({ enabled: true, remember })}
        >
          {localize("recordingSettings.recordFilesAndApps")}
        </button>
      </div>
    </dialog>
  );
}
