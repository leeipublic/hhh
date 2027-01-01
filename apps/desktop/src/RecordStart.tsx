import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { t } from "./i18n.js";
import { Icon } from "./Icons";
import { AppRecordingNotice, TrialNotice } from "./RecordingSettings";

import { mediaMessage } from "./errorText";
import { unavailableReason } from "./recordingChoice";
import {
  hasWindow,
  output,
  summary,
  type RecordingOptions,
  type RecordingPreferences,
  type allowedChoices,
} from "./recordOptions";
import {
  LENGTHS,
  bytes,
  hourlyBytes,
  windowLabel,
  type Mask,
  type Picked,
  type Support,
  type AutoTimelapse,
  type Mode,
} from "./media";
import type { Project, Status } from "./log";
import type { Report } from "./changeReport";
import "./recordStart.css";

export type Field = keyof ReturnType<typeof allowedChoices>;
export type Draft = {
  options: RecordingOptions;
  remember: boolean;
  focus?: Field;
  request: string;
  picked?: Picked;
  denied?: string;
  masks: Mask[];
  autoTimelapse: AutoTimelapse;
};
const rows = () =>
  [
    ["apps", "apps", t("runningApps.runningApps"), t("recordStart.appHint")],
    ["other", "other", t("recordStart.other"), t("recordStart.otherHint")],
    ["files", "photo", t("recordStart.files"), t("recordStart.filesHint")],
    ["images", "screen", t("recordStart.images"), t("recordStart.imagesHint")],
    [
      "video",
      "video",
      t("windowCapture.windowRecording"),
      t("recordStart.videoHint"),
    ],
  ] as const;

function Details({
  p,
  excluded,
  windowEnabled,
}: {
  p: Project;
  excluded: string;
  windowEnabled: boolean;
}) {
  const [report, set] = useState<Report | null>();

  useEffect(() => {
    let current = true;
    invoke<Report>("index_report", {
      id: p.id,
      revision: p.scopeRevision ?? 0,
      query: { summaryOnly: true },
    }).then(
      (v) => current && set(v),
      () => current && set(null),
    );
    return () => {
      current = false;
    };
  }, [p.id, p.scopeRevision]);
  return (
    <div className="choiceDetails">
      <p>
        {t("journal.projectFolder")} · {p.name}
      </p>
      {excluded && (
        <p>
          {t("preferences.pathsToExclude")} · {excluded.split("\n").join(", ")}
        </p>
      )}
      {report?.policy?.skip && (
        <p>
          {t("recordingIndex.skipInOtherFiles")} · .git, node_modules, .cache,
          __pycache__
        </p>
      )}
      <p>
        {t("recordingIndex.closerComparisonOnThisDevice")} ·{" "}
        {report === undefined
          ? t("recordingIndex.loading")
          : !report
            ? t("recordingIndex.couldnTVerifySettings")
            : report.local?.formats.join(", ") || t("journal.off")}
      </p>
      <p>{t("recordingSettings.thisDeviceStoresTheNamesOfDetected")}</p>
      {!windowEnabled && <AppRecordingNotice />}
      <p>{t("recordStart.appPolicy")}</p>
    </div>
  );
}

const sides = () => [
  t("windowCapture.topStripMenusTabs"),
  t("windowCapture.bottomStrip"),
  t("windowCapture.leftPanel"),
  t("windowCapture.rightPanel"),
];
function masksFor([top, bottom, left, right]: number[]): Mask[] {
  return [
    { x: 0, y: 0, w: 1, h: top / 100 },
    { x: 0, y: 1 - bottom / 100, w: 1, h: bottom / 100 },
    { x: 0, y: 0, w: left / 100, h: 1 },
    { x: 1 - right / 100, y: 0, w: right / 100, h: 1 },
  ].filter((m) => m.w && m.h);
}
function percentages(masks: Mask[]) {
  const values = [0, 0, 0, 0];
  for (const m of masks)
    values[m.w === 1 ? (m.y === 0 ? 0 : 1) : m.x === 0 ? 2 : 3] = Math.round(
      Math.min(m.w, m.h) * 100,
    );
  return values;
}
function Diagram({ masks }: { masks: Mask[] }) {
  return (
    <div className="choiceDiagram" aria-hidden>
      <svg viewBox="0 0 420 150" fill="none">
        <rect width="420" height="150" fill="#dee8ec" />
        <path fill="#fbf5e9" d="M64 16h292v134H64z" />
        <circle cx="252" cy="60" r="21" fill="#ffc477" />
        <path fill="#9ec1a7" d="M64 122Q136 34 210 93T356 73V150H64Z" />
        <path fill="#357266" d="M64 150Q164 136 216 108T356 94V150Z" />
        <path fill="#314b49" d="M110 141l20-79 20 79Z M158 145l16-58 16 58Z" />
        {masks.map(({ x, y, w, h }, i) => (
          <rect
            key={i}
            fill="#242936"
            x={420 * x}
            y={150 * y}
            width={420 * w}
            height={150 * h}
          />
        ))}
      </svg>
    </div>
  );
}

export function RecordStart({
  p,
  apps,
  excluded,
  support,
  allowed,
  prefs,
  draft: d,
  set,
  busy,
  limited,
  paused,
  running,
  close,
  forget,
  settings,
  pick,
  begin,
}: {
  p: Project;
  apps?: Status;
  excluded: string;
  support?: Support;
  allowed: ReturnType<typeof allowedChoices>;
  prefs: RecordingPreferences;
  draft: Draft;
  set: (draft: Draft) => void;
  busy: boolean;
  limited: boolean;
  paused: boolean;
  running: boolean;
  close: () => void;
  forget: () => void;
  settings: () => void;
  pick: () => void;
  begin: (without?: boolean) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const title = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const [details, expand] = useState(false);
  const [region, adjust] = useState<number[]>();
  const o = d.options;
  const review = !!d.picked;
  const denied = !!d.denied;
  const update = (v: Partial<RecordingOptions>) =>
    set({ ...d, options: { ...o, ...v } });
  const back = () =>
    set({
      ...d,
      picked: undefined,
      denied: undefined,
      masks: [],
      focus: undefined,
    });
  const cancel = () =>
    region ? adjust(undefined) : review || denied ? back() : close();
  const go = running
    ? t("windowCapture.addWindow")
    : paused
      ? t("recordStart.resume")
      : t("app.startRecording");
  const changed = Object.keys(o).some(
    (k) =>
      o[k as keyof RecordingOptions] !==
      prefs.options[k as keyof RecordingOptions],
  );
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.querySelector(".choiceBody")?.scrollTo(0, 0);
    (d.focus && !review
      ? el.querySelector<HTMLInputElement>("#choice-" + d.focus + ":enabled")
      : null
    )?.focus();
    if (!el.querySelector("input:focus"))
      heading.current?.focus({ preventScroll: true });
  }, [review, denied, !!region]);
  const keep = !running && (
    <label className="choiceKeep">
      <input
        type="checkbox"
        checked={d.remember}
        disabled={busy || (limited && !prefs.limitedApps)}
        onChange={(e) => set({ ...d, remember: e.target.checked })}
      />
      {prefs.saved ? t("recordStart.update") : t("recordStart.save")}
    </label>
  );
  return (
    <dialog
      ref={dialog}
      className="recordStart"
      aria-labelledby={title}
      onCancel={(e) => {
        e.preventDefault();
        if (!busy) cancel();
      }}
      onKeyDown={(e) => {
        if (e.key === "Escape") e.stopPropagation();
      }}
    >
      <div className="choiceHeader">
        <h2 ref={heading} tabIndex={-1} id={title}>
          {region
            ? t("recordStart.region")
            : denied
              ? running
                ? t("recordStart.failed")
                : t("recordStart.before")
              : review
                ? t("recordStart.review")
                : t("recordStart.choose")}
        </h2>
        <small>
          <Icon name="folder" />{" "}
          <span className="choiceFolder" title={p.name}>
            {p.name}
          </span>{" "}
          ·{" "}
          {d.picked ? (
            <>
              <b>{windowLabel(d.picked)}</b> · {t("recordStart.oneWindow")}
            </>
          ) : (
            t("recordStart.base")
          )}
        </small>
      </div>
      <div className="choiceBody">
        {region ? (
          <>
            <Diagram masks={masksFor(region)} />
            <p>{t("windowCapture.coveredAreasAreRemovedBeforeSavingAnd")}</p>
            {sides().map((name, i) => (
              <label className="choiceSide" key={name}>
                {name}
                <input
                  type="number"
                  min={0}
                  max={99 - region[i ^ 1]}
                  value={region[i] || ""}
                  placeholder="0"
                  onChange={(e) =>
                    adjust(
                      region.map((n, j) =>
                        i === j
                          ? Math.max(
                              0,
                              Math.min(
                                99 - region[i ^ 1],
                                Math.floor(Number(e.target.value)),
                              ),
                            )
                          : n,
                      ),
                    )
                  }
                />
                %
              </label>
            ))}
            <button onClick={() => adjust([0, 0, 0, 0])}>
              {t("recordStart.whole")}
            </button>
          </>
        ) : denied ? (
          <>
            <p role="alert">{mediaMessage(d.denied)}</p>
            <p>{t("recordStart.once")}</p>
            {!running && (
              <button onClick={() => begin(true)} disabled={busy}>
                {t("recordStart.without")}
              </button>
            )}
          </>
        ) : review ? (
          <>
            <Diagram masks={d.masks} />
            <div className="spread">
              <small>
                {percentages(d.masks)
                  .map((n, i) => (n ? sides()[i] + " " + n + "%" : ""))
                  .filter(Boolean)
                  .join(" · ") || t("recordStart.whole")}
              </small>
              <button
                className="border"
                disabled={busy}
                onClick={() => adjust(percentages(d.masks))}
              >
                <Icon name="region" />
                {t("recordStart.region")}
              </button>
            </div>
            {o.video && support && (
              <>
                <label className="choiceSide">
                  {t("windowCapture.recordingMode")}
                  <select
                    value={o.mode}
                    onChange={(e) => update({ mode: e.target.value as Mode })}
                  >
                    {support.modes.map((m) => (
                      <option key={m} value={m}>
                        {m === "smart"
                          ? t("windowCapture.smartRecommended")
                          : m === "interval"
                            ? t("windowCapture.interval")
                            : t("windowCapture.video")}
                      </option>
                    ))}
                  </select>
                </label>
                {o.mode === "interval" && (
                  <label className="choiceSide">
                    {t("windowCapture.interval")}
                    <select
                      value={o.seconds}
                      onChange={(e) =>
                        update({ seconds: Number(e.target.value) })
                      }
                    >
                      {support.intervals.map((n) => (
                        <option value={n} key={n}>
                          {t("windowCapture.sS", { s: n })}
                        </option>
                      ))}
                    </select>
                  </label>
                )}
                <small>
                  {t("windowCapture.estimatedStorage")}
                  {t("windowCapture.about")}
                  {bytes(hourlyBytes(o.mode, o.seconds))}
                  {t("affix.perHour")}
                </small>
                <details>
                  <summary>{t("windowCapture.timelapse")}</summary>
                  <label className="choiceKeep">
                    <input
                      type="checkbox"
                      checked={d.autoTimelapse.enabled}
                      onChange={(e) =>
                        set({
                          ...d,
                          autoTimelapse: {
                            ...d.autoTimelapse,
                            enabled: e.target.checked,
                          },
                        })
                      }
                    />
                    {t("windowCapture.makeAutomaticallyAfterStopping")}
                  </label>
                  <label className="choiceSide">
                    {t("windowCapture.length")}
                    <select
                      disabled={!d.autoTimelapse.enabled}
                      value={d.autoTimelapse.seconds}
                      onChange={(e) =>
                        set({
                          ...d,
                          autoTimelapse: {
                            ...d.autoTimelapse,
                            seconds: Number(e.target.value),
                          },
                        })
                      }
                    >
                      {LENGTHS.map((s) => (
                        <option value={s} key={s}>
                          {t("windowCapture.sS", { s })}
                        </option>
                      ))}
                    </select>
                  </label>
                </details>
              </>
            )}
            <p>
              <b>{summary(o)}</b>
            </p>
            <p>
              {t("recordStart.alert")} {t("recordStart.local")}
            </p>
            <button onClick={pick} disabled={busy}>
              <Icon name="tile" />
              {t("recordStart.repick")}
            </button>
            {o.video && keep}
          </>
        ) : (
          <>
            {rows()
              .filter(
                ([key]) => !running || key === "images" || key === "video",
              )
              .map(([key, icon, name, hint]) => (
                <div key={key}>
                  {key === "apps" && <h3>{t("recordStart.also")}</h3>}
                  {key === "images" && <h3>{t("recordStart.window")}</h3>}
                  <label className="choiceOption">
                    <Icon name={icon} />
                    <span>
                      <b>{name}</b>
                      <small id={"choice-hint-" + key}>{hint}</small>
                      {key === "apps" &&
                        prefs.limitedApps &&
                        allowed.apps &&
                        !o.apps && <small>{t("recordStart.consent")}</small>}
                      {key === "apps" && o.apps && (
                        <>
                          <small>{t("recordStart.appDetail")}</small>
                          {apps?.localTrial && <TrialNotice />}
                        </>
                      )}
                      {!allowed[key] && (
                        <small>
                          {key === "apps"
                            ? (unavailableReason(apps) ??
                              t("recordStart.appOff"))
                            : t("recordStart.off")}
                        </small>
                      )}
                    </span>
                    <input
                      id={"choice-" + key}
                      type="checkbox"
                      aria-label={name}
                      aria-describedby={"choice-hint-" + key}
                      disabled={busy || !allowed[key]}
                      checked={o[key]}
                      onChange={(e) => update({ [key]: e.target.checked })}
                    />
                  </label>
                  {key === "apps" && !allowed.apps && (
                    <button onClick={settings}>
                      {t("recordStart.appSettings")}
                    </button>
                  )}
                </div>
              ))}
            <details onToggle={(e) => expand(e.currentTarget.open)}>
              <summary>{t("recordStart.details")}</summary>
              {details && (
                <Details
                  p={p}
                  excluded={excluded}
                  windowEnabled={hasWindow(o)}
                />
              )}
            </details>
            <small>{t("recordStart.local")}</small>
            {prefs.saved && !running && (
              <button disabled={busy} onClick={forget}>
                {t("recordStart.forget")}
              </button>
            )}
          </>
        )}
      </div>
      <div className="choiceBottom">
        {!region && !denied && (
          <div role="status" aria-atomic="true">
            {hasWindow(o) && (
              <p className="choiceOutput">
                {output(o)} {!review && t("recordStart.every")}
              </p>
            )}
            {changed && !d.remember && <small>{t("recordStart.once")}</small>}
          </div>
        )}
        {!region && !review && !denied && keep}
        <div className="choiceActions">
          <button disabled={busy} className="border" onClick={cancel}>
            {region
              ? t("windowCapture.cancel")
              : denied
                ? t("journal.back")
                : review
                  ? t("recordStart.edit")
                  : t("windowCapture.cancel")}
          </button>
          {region ? (
            <button
              className="solid"
              onClick={() => {
                set({ ...d, masks: masksFor(region) });
                adjust(undefined);
              }}
            >
              {t("recordStart.apply")}
            </button>
          ) : !review && hasWindow(o) ? (
            <button className="solid" disabled={busy} onClick={pick}>
              <Icon name="tile" />
              {denied ? t("windowCapture.chooseAgain") : t("recordStart.pick")}
            </button>
          ) : (
            <button
              className="solid"
              disabled={busy || (running && !hasWindow(o))}
              onClick={() => begin()}
            >
              <Icon name="play" />
              {limited && !(prefs.limitedApps && o.apps)
                ? t("recordStart.unavailable")
                : go}
            </button>
          )}
        </div>
      </div>
    </dialog>
  );
}
