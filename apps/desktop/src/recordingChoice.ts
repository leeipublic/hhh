import { t as localize } from "./i18n.js";
import type { Choice, Mode, Status } from "./log.js";
export function decideStart(
  status: Pick<Status, "available" | "mode"> | undefined,
): "wait" | "filesOnly" | "ask" | "include" {
  if (!status) return "wait";
  if (!status.available || status.mode === "never") return "filesOnly";
  return status.mode === "always" ? "include" : "ask";
}

// A resume follows the current mode without asking again: "always" adds apps,
// "ask" keeps the session's earlier answer and "never" records files only.
// Undefined lets the host apply the same rule while the status is loading.
export function resumeChoice(
  status: Pick<Status, "available" | "mode"> | undefined,
  previous: boolean,
): Choice | undefined {
  const mode = decideStart(status);
  if (mode === "wait") return undefined;
  return {
    enabled: mode === "include" || (mode === "ask" && previous),
    remember: false,
  };
}

export const modeLabel = (mode: Mode) =>
  mode === "ask"
    ? localize("recordingChoice.askEveryTime")
    : mode === "always"
      ? localize("recordingChoice.alwaysIncludeApps")
      : localize("recordingChoice.neverRecordApps");

// Why this build cannot record apps, or undefined when it can.
export function unavailableReason(
  status: Pick<Status, "available" | "unavailable"> | undefined,
): string | undefined {
  if (!status || status.available) return undefined;
  const reason = status.unavailable;
  switch (reason?.code) {
    case "build_disabled":
      return localize("recordingChoice.thisBuildDoesNotIncludeAppRecording");
    case "unsupported_arch":
      return localize("recordingChoice.appRecordingIsNotYetSupportedOn");
    case "os_unknown":
      return localize("recordingChoice.appRecordingIsOffBecauseTheMacOS");
    case "os_changed":
      return localize("recordingChoice.appRecordingIsOffBecauseMacOSChanged", {
        built: String(reason.built),
        current: String(reason.current),
      });
    case "unsupported_platform":
      return localize("recordingChoice.appRecordingIsNotSupportedOnThis");
    default:
      return localize("recordingChoice.appRecordingIsNotSupportedInThis");
  }
}

// One line for the start controls when a saved app choice cannot apply.
export function filesOnlyNotice(
  status: Pick<Status, "available" | "unavailable" | "mode"> | undefined,
): string | undefined {
  const reason = unavailableReason(status);
  if (!status || !reason || status.mode === "never") return undefined;
  return (
    localize("recordingChoice.modeCanTApplySoOnlyFiles", {
      mode: String(modeLabel(status.mode)),
    }) + reason
  );
}
