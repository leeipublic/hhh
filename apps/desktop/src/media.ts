// Window recording commands and their answers. The webview only sees media
// IDs, aliases, times and counts: never pixels, video, keys or paths. Times
// are UTC milliseconds.
import { t as localize, locale } from "./i18n.js";
import { invoke } from "@tauri-apps/api/core";

export type Mode = "smart" | "interval" | "normal";
export type Layout = "single" | "split" | "active";
export type Aspect = "16:9" | "9:16" | "1:1";
/** A range [start, end) in UTC ms. */
export type Range = { start: number; end: number };
/** An area to leave out, as fractions of the window from its top left. */
export type Mask = { x: number; y: number; w: number; h: number };
export type AutoTimelapse = { enabled: boolean; seconds: number };

export type Support = {
  built: boolean;
  available: boolean;
  reason?: string;
  modes: Mode[];
  maxWindows: number;
  intervals: number[];
};
export type TrackState =
  | "connecting"
  | "recording"
  | "paused"
  | "gap"
  | "stopped"
  | "failed";
export type RenderState =
  | "queued"
  | "planning"
  | "rendering"
  | "verifying"
  | "ready"
  | "failed"
  | "cancelled";
type WindowName = {
  alias: string;
  ordinal?: number;
  appDisplayName?: string;
  appIndex?: number;
};

/** Keep a duplicate number distinct from a digit ending the product name. */
export function windowSuffix(product: string, index?: number) {
  if (!index) return "";
  return /[0-9]$/.test(product) ? ` · ${index}` : ` ${index}`;
}

/** Display only. Legacy versions returned an already localized alias. */
export function windowLabel(window?: WindowName) {
  if (window?.appDisplayName) {
    const { appDisplayName, appIndex } = window;
    return appDisplayName + windowSuffix(appDisplayName, appIndex);
  }
  const number =
    window?.ordinal ??
    /^(?:창|Window) ([1-9]\d*)$/.exec(window?.alias ?? "")?.[1];
  const noun = localize("media.window");
  return number ? `${noun} ${number}` : noun;
}

export type MediaTrack = WindowName & {
  images?: boolean;
  video?: boolean;
  id: string;
  ordinal: number;
  state: TrackState;
  reason?: string;
  startedAt: number;
  endedAt?: number;
  frames: number;
  bytes: number;
  /** Areas left out of this window. */
  masks?: number;
};
export type MediaStatus = {
  addImages?: boolean;
  addVideo?: boolean;
  images?: boolean;
  video?: boolean;
  imageCount?: number;
  imageError?: string;
  project: string;
  session?: string;
  run?: string;
  mode: Mode;
  state:
    | "off"
    | "selecting"
    | "ready"
    | "recording"
    | "stopping"
    | "finalizing";
  tracks: MediaTrack[];
  usedBytes: number;
  limitBytes: number;
  remainingBytes?: number;
  warning?: "space_80" | "overload";
  autoTimelapse: AutoTimelapse;
  /** The last render that ran or finished. */
  render?: JobStatus;
  /** Every render still in progress. */
  renders?: JobStatus[];
};
export type JobStatus = {
  job: string;
  state: RenderState;
  progress: number;
  reason?: string;
};
export type Picked = WindowName & { token: string; expiresAt: number };
export type Started = { run: string; track: string; generation: number };
export type Source = "local_snapshot" | "rescan" | "historical_import";
export type Marker = {
  row: number;
  at: number;
  source: Source;
  candidates: string[];
  linked?: string | null;
  revision: number;
};
export type Gap = Range & { reason: string };
export type Track = WindowName & {
  id: string;
  run: string;
  spans: Range[];
  gaps: Gap[];
};
export type Frame = { output: number; at: number; track: string };
export type Render = {
  job: string;
  state: RenderState;
  seconds: number;
  layout: Layout;
  hidden?: Range[];
  /** The stored result an export must name; set once ready. */
  version?: string;
  frames?: Frame[];
};
export type Page = {
  markers: Marker[];
  tracks: Track[];
  renders: Render[];
  next?: string;
};
export type Affected = {
  tracks: number;
  renders: number;
  bytes: number;
  /** Sent back to confirm exactly this deletion. */
  version: string;
};
export type Target = { track?: string; render?: string };

/** Arguments and answer of each command. */
type Commands = {
  media_support: [Record<string, never>, Support];
  media_status: [{ project: string }, MediaStatus];
  media_prepare: [
    {
      project: string;
      scopeRevision: number;
      request: string;
      owner: string;
      options: import("./recordOptions.js").RecordingOptions;
      session?: string;
    },
    Picked,
  ];
  media_discard: [{ token: string }, void];
  media_pick: [
    {
      project: string;
      session: string;
      scopeRevision: number;
      request: string;
    },
    Picked,
  ];
  media_start: [
    {
      project: string;
      session: string;
      token: string;
      consent: number;
      images?: boolean;
      video?: boolean;
      mode: Mode;
      interval?: number;
      masks: Mask[];
      autoTimelapse: AutoTimelapse;
      request: string;
    },
    Started,
  ];
  media_add: [
    {
      project: string;
      run: string;
      token: string;
      masks: Mask[];
      request: string;
    },
    Started,
  ];
  media_stop: [
    {
      project: string;
      run: string;
      track?: string;
      request: string;
      output?: "images" | "video";
    },
    { stoppedAt: number; state: string },
  ];
  media_stop_all: [Record<string, never>, Record<string, never>];
  timeline_page: [
    {
      project: string;
      session: string;
      from?: number;
      to?: number;
      cursor?: string;
      limit?: number;
    },
    Page,
  ];
  timeline_link: [
    {
      project: string;
      session: string;
      row: number;
      track: string | null;
      revision: number;
    },
    { revision: number },
  ];
  media_seek: [
    { target: Target; at: number; seq: number },
    { at: number; seq: number; state: string },
  ];
  media_play: [
    {
      owner: number;
      seq: number;
      playing?: boolean;
      bounds?: number[];
      close: boolean;
    },
    { at: number; state: string; seq: number },
  ];
  timelapse_build: [
    {
      project: string;
      session: string;
      seconds: number;
      layout: Layout;
      tracks?: string[];
      excluded: Range[];
      hidden?: Range[];
      pins: number[];
      aspect: Aspect;
    },
    /** `jobs` holds one job per window for the per-window layout. */
    { job: string; jobs?: string[] },
  ];
  timelapse_cancel: [{ job: string }, unknown];
  media_export: [
    { render: string; version: string; request: string },
    { state: "saved" | "cancelled" },
  ];
  media_delete: [
    {
      project: string;
      run?: string;
      track?: string;
      render?: string;
      /** The preview's version; leave it out to only preview. */
      confirm?: string;
    },
    { affected: Affected; done: boolean },
  ];
};

/** Calls a media command. Rejections carry the native error code. */
export function media<K extends keyof Commands>(
  name: K,
  args: Commands[K][0],
): Promise<Commands[K][1]> {
  return invoke<Commands[K][1]>(name, args);
}

/** The window-recording consent text this build shows. Raise it when the
 * text changes so an earlier answer is not reused. */
export const CONSENT = 1;
/** Timelapse lengths offered, in seconds. */
export const LENGTHS = [15, 30, 60, 180, 300];
/** A fresh ID for one click, so a retried request is not run twice. */
export const requestId = () =>
  Date.now().toString(36) + Math.random().toString(36).slice(2, 10);

/** Rough bytes per hour for one window, shown before recording starts:
 * about 4 Mbit/s for normal video and about 150 KB per stored still. */
export function hourlyBytes(mode: Mode, interval = 2) {
  const still = 150_000;
  if (mode === "normal") return (4_000_000 / 8) * 3600;
  if (mode === "interval") return Math.round((3600 / interval) * still);
  // Smart keeps at most 4 changes a second; typical work changes far less.
  return Math.round(0.5 * 3600 * still);
}

/** A byte count in the largest unit that keeps it at or above 1. */
export function bytes(n: number) {
  const units = ["byte", "kilobyte", "megabyte", "gigabyte", "terabyte"];
  let i = 0;
  while (n >= 1000 && i < units.length - 1) {
    n /= 1000;
    i++;
  }
  return new Intl.NumberFormat(locale(), {
    style: "unit",
    unit: units[i],
    unitDisplay: "short",
    maximumFractionDigits: i > 1 ? 1 : 0,
  }).format(n);
}

/** A wall-clock time with seconds, as the timeline lists it. */
export const clock = (t: number) =>
  new Date(t).toLocaleTimeString(locale(), {
    hourCycle: "h23",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });

/** A length of time such as "1:05:03" or "4:07". */
export function span(ms: number) {
  const s = Math.max(0, Math.round(ms / 1000));
  const h = Math.floor(s / 3600),
    m = Math.floor(s / 60) % 60,
    r = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${r}` : `${m}:${r}`;
}
