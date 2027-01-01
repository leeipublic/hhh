import { invoke } from "@tauri-apps/api/core";
import { t } from "./i18n.js";
import type { Mode, Support } from "./media.js";
import type { Snapshot } from "./log.js";

export type RecordingOptions = {
  apps: boolean;
  other: boolean;
  files: boolean;
  images: boolean;
  video: boolean;
  mode: Mode;
  seconds: number;
};
export type RecordingPreferences = {
  owner: string;
  revision: number;
  saved: boolean;
  limitedApps?: boolean;
  options: RecordingOptions;
  active?: RecordingOptions | null;
};

export function readChoices(id: string) {
  return invoke<RecordingPreferences>("recording_preferences", { id }).then(
    (p) => {
      if (
        !p?.options ||
        typeof p.saved !== "boolean" ||
        typeof p.owner !== "string" ||
        !Number.isSafeInteger(p.revision) ||
        [p.options, p.active].some(
          (o) =>
            o != null &&
            ([o.apps, o.other, o.files, o.images, o.video].some(
              (v) => typeof v !== "boolean",
            ) ||
              !["smart", "interval", "normal"].includes(o.mode) ||
              ![1, 2, 5, 10].includes(o.seconds)),
        )
      )
        throw new Error("preferences");
      return p;
    },
  );
}

export function allowedChoices(data: Snapshot, support?: Support) {
  const apps = data.appRecording;
  return {
    apps: !!apps?.available && apps.mode !== "never" && !apps.error,
    other: true,
    files: !!data.scenes,
    images: !!support?.available,
    video: !!support?.available && !!support.modes.length,
  };
}
export const hasWindow = (o: RecordingOptions) => o.images || o.video;
export const noWindow = (o: RecordingOptions) => ({
  ...o,
  images: false,
  video: false,
});
export function summary(o: RecordingOptions) {
  return [
    t("recordStart.summaryBase"),
    o.apps && t("preferences.appActivity"),
    o.other && t("recordStart.summaryOther"),
    o.files && t("recordStart.summaryFiles"),
    o.images && t("recordStart.summaryImages"),
    o.video && t("recordStart.summaryVideo"),
  ]
    .filter(Boolean)
    .join(" · ");
}
export function output(o: Pick<RecordingOptions, "images" | "video">) {
  return o.images
    ? o.video
      ? t("recordStart.both")
      : t("recordStart.onlyImages")
    : o.video
      ? t("recordStart.onlyVideo")
      : "";
}
