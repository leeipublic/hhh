import { tr } from "./i18n.js";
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
    ? tr("매번 물어보기", "Ask every time")
    : mode === "always"
      ? tr("항상 함께 기록하기", "Always include apps")
      : tr("기록하지 않기", "Never record apps");

// Why this build cannot record apps, or undefined when it can.
export function unavailableReason(
  status: Pick<Status, "available" | "unavailable"> | undefined,
): string | undefined {
  if (!status || status.available) return undefined;
  const reason = status.unavailable;
  switch (reason?.code) {
    case "build_disabled":
      return tr(
        "이 빌드에는 앱 기록 기능이 포함되지 않았어요.",
        "This build does not include app recording.",
      );
    case "unsupported_arch":
      return tr(
        "Intel Mac에서는 아직 앱 기록을 지원하지 않아요.",
        "App recording is not yet supported on Intel Macs.",
      );
    case "os_unknown":
      return tr(
        "macOS 빌드를 확인할 수 없어 앱 기록을 껐어요.",
        "App recording is off because the macOS build could not be checked.",
      );
    case "os_changed":
      return tr(
        `macOS가 바뀌어 앱 기록이 꺼졌어요. 이 macOS에서 앱을 다시 빌드하세요. (빌드 ${reason.built} → 현재 ${reason.current})`,
        `App recording is off because macOS changed. Rebuild the app on this macOS. (Built for ${reason.built}, now ${reason.current})`,
      );
    case "unsupported_platform":
      return tr(
        "이 운영체제에서는 앱 기록을 지원하지 않아요.",
        "App recording is not supported on this operating system.",
      );
    default:
      return tr(
        "이 환경에서는 앱 기록을 지원하지 않아요.",
        "App recording is not supported in this environment.",
      );
  }
}

// One line for the start controls when a saved app choice cannot apply.
export function filesOnlyNotice(
  status: Pick<Status, "available" | "unavailable" | "mode"> | undefined,
): string | undefined {
  const reason = unavailableReason(status);
  if (!status || !reason || status.mode === "never") return undefined;
  return (
    tr(
      `'${modeLabel(status.mode)}'를 적용할 수 없어 파일만 기록해요. `,
      `'${modeLabel(status.mode)}' can't apply, so only files are recorded. `,
    ) + reason
  );
}
