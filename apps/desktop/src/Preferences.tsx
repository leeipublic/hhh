import { t as localize } from "./i18n.js";
import { aboutLabel } from "./editionText";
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
  appsPage,
  edit: editChoices,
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
  appsPage?: boolean;
  edit?: (focus?: "apps") => void;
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
  const [page, set] = useState(appsPage ? 2 : scopePage ? 1 : privacy ? 3 : 0);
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
    localize("preferences.general"),
    localize("preferences.workLog"),
    localize("preferences.appActivity"),
    localize("preferences.privacy"),
    localize("preferences.storage"),
    ...added.map(({ label }) => label()),
    localize("preferences.about"),
  ];
  return (
    <dialog
      className="deskDialog preferences"
      aria-label={localize("preferences.recordingSettings")}
      onCancel={close}
      ref={el}
    >
      <div className="spread">
        <h2>{localize("preferences.settings")}</h2>
        <button
          aria-label={localize("preferences.closeSettings")}
          onClick={close}
        >
          <Icon name="close" />
        </button>
      </div>
      <div className="preflayout">
        <nav
          className="pinned"
          aria-label={localize("preferences.settingsCategories")}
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
          {data.recordingChoices && p && (page === 1 || page === 2) && (
            <button
              disabled={!editChoices}
              className="border"
              onClick={() => {
                close();
                editChoices?.(page === 2 ? "apps" : undefined);
              }}
            >
              <Icon name="settings" />
              {p.name} · {localize("recordStart.edit")}
            </button>
          )}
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
                {localize("preferences.launchAtSignIn")}
              </label>
              <button className="border" onClick={() => set(1)}>
                {localize("preferences.autoPauseSettings")}{" "}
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
                  {localize("preferences.autoPause")}
                </label>
                <Help label={localize("preferences.autoPause")}>
                  {localize("preferences.onlyTheTimeSinceYourLastInput")}
                </Help>
              </div>
              {!j.supported && (
                <small>
                  {localize("preferences.activityUnavailableOnThisDevice")}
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
                  {localize("preferences.pauseAfter")}{" "}
                  <input
                    aria-label={localize("preferences.idleTime")}
                    type="number"
                    min="1"
                    max="1440"
                    required
                    value={minutes}
                    onChange={(e) => edit(e.target.value)}
                  />
                  {localize("preferences.minIdle")}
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
                      {localize("preferences.min")}
                    </button>
                  ))}
                  {minutes !== String(pref.minutes) && (
                    <button disabled={busy} className="solid">
                      {localize("preferences.apply")}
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
                {localize("preferences.resumeWhenActivityIsDetected")}
              </label>
              {p && !j.active[p.id] && (
                <details>
                  <summary>
                    {p.name} {localize("preferences.pathsToExclude")}
                  </summary>
                  <textarea
                    aria-label={localize("preferences.addExclusions")}
                    rows={3}
                    value={value}
                    onChange={(e) => onChange(e.target.value)}
                  />
                  <small>
                    {localize(
                      "preferences.enterOnePathPerLineExclusionsBecome",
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
                  choices={data.recordingChoices}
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
              <p>{wording("preferences.privacy")}</p>
              <button className="border" onClick={() => set(2)}>
                {localize("preferences.manageAppPermissions")}{" "}
                <Icon name="arrow" />
              </button>
            </>
          )}
          {page === 4 &&
            (p && !offline ? (
              <>
                <b>{p.name}</b>
                <small>
                  {localize("preferences.checkHistoryStorageAndBackupStatus")}
                </small>
                <div className="legacy">
                  <HistoryStorage compact id={p.id} />
                </div>
              </>
            ) : (
              <small>{localize("preferences.connectAProjectFirst")}</small>
            ))}
          {added.map(
            ({ Page }, i) => page === 5 + i && <Page key={i} data={data} />,
          )}
          {page === about && (
            <>
              <span className="logo" role="img" aria-label="hhh." />
              <small>{aboutLabel(data.appVersion)}</small>
            </>
          )}
          {error && <p role="alert">{error}</p>}
        </div>
      </div>
    </dialog>
  );
}
