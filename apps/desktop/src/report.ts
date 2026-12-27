import { language, t } from "./i18n.js";

export function utcOffset(minutes: number) {
  const absolute = Math.abs(minutes);
  const pad = (value: number) => String(value).padStart(2, "0");
  return (
    (minutes > 0 ? "-" : "+") +
    pad(Math.floor(absolute / 60)) +
    ":" +
    pad(absolute % 60)
  );
}

export function defaultOptions() {
  return {
    projectLabel: t("report.defaultName"),
    creatorLabel: "",
    locale: language(),
    zoneName: Intl.DateTimeFormat().resolvedOptions().timeZone,
    timeZone: utcOffset(new Date().getTimezoneOffset()),
    includeApps: false,
    showAppNames: false,
    includeImages: false,
  };
}

export type ReportOptions = ReturnType<typeof defaultOptions>;
export type Receipt = {
  reportId: string;
  issuedMs: number;
  cutoffMs: number;
  sha256: string;
  pages: number;
  byteLength: number;
  saved?: boolean;
};
export type Summary = {
  sessions: number;
  events: number;
  files: number;
  scenes: number;
  images: number;
  apps: number;
  recordings: number;
  exceptions: number;
  workMs: number;
  byteLength: number;
  excluded: number;
  firstMs?: number | null;
  cutoffMs?: number;
  observed?: number;
  imported?: number;
  rescans?: number;
  corrected?: number;
  pausedMs?: number;
  gaps?: number;
  unsupported?: number;
  maskedApps?: number;
  excludedApps?: number;
  unavailableRecordings?: boolean;
  unavailableScenes?: boolean;
};
export type Status =
  | { stage: "collecting" | "rendering" }
  | { stage: "failed"; error?: string }
  | { stage: "ready"; pages: number; summary: Summary };
export type Verification = {
  signature:
    | "intact"
    | "changed"
    | "missing"
    | "invalid"
    | "unsupported"
    | "unreadable";
  attachment: "match" | "mismatch" | "unchecked";
  trust: "self_signed" | "unknown";
  reportId: string | null;
  sha256: string;
  comparison: "match" | "different" | "no_reference";
};

// null explicitly requests a signature check without a reference. An invalid
// value must never be submitted as a missing reference.
export function fingerprint(value: string) {
  const digest = value.trim().toLowerCase();
  if (!digest) return null;
  return /^[a-f0-9]{64}$/.test(digest) ? digest : undefined;
}

export function reportError(error: unknown) {
  switch (error) {
    case "report_busy":
      return t("report.busy");
    case "report_unavailable":
      return t("report.unavailable");
    case "report_empty":
      return t("report.empty");
    case "report_invalid":
      return t("report.invalid");
    case "report_stale":
      return t("report.stale");
    case "report_storage":
      return t("import.checkWritePermissionsAndFreeSpace");
    case "report_folder":
      return t("report.insideProject");
    case "report_limit":
      return t("report.limit");
    case "report_timeout":
      return t("report.timeout");
    default:
      return t("report.failed");
  }
}
