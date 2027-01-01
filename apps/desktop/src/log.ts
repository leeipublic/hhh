import { t as localize } from "./i18n.js";
import { t } from "./i18n.js";
import type { MediaStatus } from "./media.js";
export type Mode = "ask" | "always" | "never";
export type Choice = { enabled: boolean; remember: boolean };
export type Counts = {
  checked: number;
  excluded: number;
  excludedFolders: number;
  unsupported: number;
  candidates: number;
  formats: string[];
};
type Report = {
  finished_at?: number;
  counts?: Counts | null;
  total: number;
  processed: number;
  rechecking?: number;
  new_versions: number;
  duplicates: number;
  undated: number;
  conflicts: number;
  failed: number;
  reasons: Record<string, number>;
};
export type ImportStatus = {
  stopped?: boolean;
  running: boolean;
  resumable?: boolean;
  enumerating?: boolean;
  single_file?: boolean;
  error?: string | null;
  report: Report;
  resume_report?: Report | null;
};
export type Live = {
  id?: string;
  startedAt: number;
  end: number;
  lastGood: number | null;
  age: number | null;
  stopped: boolean;
  reason: string | null;
  count: number;
  event: [number, string] | null;
  apps?: {
    iconKey?: string | null;
    id: number;
    name: string;
    running: number | null;
    foreground: number | null;
    active?: number | null;
    front: boolean;
    open: boolean;
  }[];
  gapCount?: number;
  gaps?: {
    fromMs: number;
    toMs: number | null;
    reason: string;
    channel: string;
  }[];
};
// Why app session recording cannot run. Only build identifiers are included.
export type Unavailable =
  | {
      code:
        | "build_disabled"
        | "unsupported_arch"
        | "os_unknown"
        | "unsupported_platform";
    }
  | { code: "os_changed"; built: string; current: string };
export type Status = {
  live?: Record<string, Live>;
  localTrial?: boolean;
  blocked?: string[];
  mode: Mode;
  available: boolean;
  // Absent from hosts older than the field. Null while available.
  unavailable?: Unavailable | null;
  active: string[];
  error?: boolean;
};
type DetailV2 = {
  source: "live" | "rescan";
  state: "baseline" | "compared" | "partial" | "unavailable";
  basis: number | null;
  revision: number;
  facts: Record<string, number>;
  regions?: boolean;
};
export type Row = {
  detail_v2?: DetailV2;
  id: number;
  relative: string;
  // Local-only, authenticated by the host. Never copy into a publication.
  local_changes?: {
    nodes_repositioned?: number;
    style_table_changed?: number;
    cell_styles_changed?: number;
    worksheets_changed?: number;
    address_compared_sheets?: number;
    cell_values_changed?: number;
    formulas_changed?: number;
    cells_added?: number;
    cells_removed?: number;
    slides_with_changed_text_runs?: number;
    slide_moves?: number;
    objects_moved?: number;
    picture_parts_changed?: number;
    slides_with_changed_object_counts?: number;
    composite_changed?: boolean;
    /** 64-pixel regions changed in the composite, when both versions had them. */
    tiles_changed?: number;
    tiles_total?: number;
  };
  currentRelative?: string;
  priorRelatives?: string[];
  correction?: "linked" | "separated";
  previous?: number | null;
  epoch?: number;
  history?: string[];
  earlier?: number | null;
  history_revision?: number;
  can_undo?: boolean;
  paired_undo?: boolean;
  evidence?: {
    embedded_day: string | null;
    embedded_stamp?: string | null;
    file_day: string | null;
    file_stamp?: string | null;
    assigned_source?: "embedded" | "file" | "manual" | null;
    conflict: boolean;
  };
  record: {
    analyzer?: { id: string; version: string };
    observed_at?: string;
    analyzed_at?: string;
    observation: {
      source: string;
      format?: string;
      date?: string;
      date_source?: string;
      state: string;
      changes?: {
        composite_changed?: boolean;
        worksheets_net_change?: number;
        slides_net_change?: number;
        nodes_net_change?: number;
        layers_net_change?: number;
        mask_changed?: boolean;
        characters_added?: number;
        characters_removed?: number;
      };
      metrics?: {
        characters?: number;
        editor_seconds?: number;
        worksheets?: number;
        slides?: number;
        nodes?: number;
        layers?: number;
      };
      revision_marks?: { insertions: number; deletions: number };
      limits?: string[];
    };
  };
};
type Log = { rows: Row[]; pending: number };
export type Project = Log & {
  index?: {
    state: "queued" | "indexing" | "ready" | "failed" | "cleared";
    ticket: string | null;
    remaining: number;
  } | null;
  inventory?: {
    skipped?: number;
    byteTrackedSkipped?: number;
    untrackedOther?: number;
    // Supported documents that could not be opened, with up to three
    // relative paths. They do not block recording unless all are.
    unreadable?: number;
    unreadablePaths?: string[];
    scanning: boolean;
    counts: Counts;
    incomplete: boolean;
    pending: boolean;
  } | null;
  scopeRevision?: number;
  splitParent?: string;
  recordingPeers?: string[];
  startedAt?: number | null;
  elapsedMs?: number;
  importState?: ImportStatus;
  id: string;
  name: string;
  tracking: boolean;
  // A runtime error code, such as one of the index codes
  // "folder_unavailable", "unopenable", "network_folder" and "index".
  error: string | null;
};
export type Part = {
  at: number;
  to: number;
  kind: "running" | "manual" | "auto" | "gap";
};
export type Session = {
  id: string;
  project: string;
  title: string;
  state: Part["kind"] | "ended" | "recovered";
  parts: Part[];
  rows: number[];
  captures: string[];
  apps: boolean;
  // Window-recording runs of this session. Present only when the host
  // records windows; `captures` stays for app recording.
  media?: string[];
  mediaPending?: boolean;
};
type Pref = { enabled: boolean; minutes: number; resume: boolean };
export type Journal = {
  active: Record<string, Session>;
  settings: Pref;
  revision: number;
  error: boolean;
  supported: boolean;
};
export type Snapshot = {
  recordingChoices?: boolean;
  appVersion?: string;
  journal?: Journal;
  appRecording?: Status;
  scenes?: boolean;
  inspection?: boolean;
  experimentalSuggestions?: boolean;
  projects: Project[];
  apps: (string | { name: string; iconKey?: string | null })[];
  autostart: boolean;
  restoreFailed?: boolean;
  keychain?: { count: number; ticket: number; project: boolean };
  // Window recording by project, absent when nothing is recorded.
  media?: Record<string, MediaStatus>;
};
export const clean = (path: string) => path.replaceAll("\\", "/");
export function liveVersion(row: Row) {
  const { source, format } = row.record.observation;
  return (
    (source === "local_snapshot" || source === "rescan") &&
    !!format &&
    Number.isSafeInteger(row.epoch) &&
    (row.epoch ?? 0) > 0
  );
}
type Location = Pick<Row, "relative" | "currentRelative" | "priorRelatives">;

export function currentPath(row: Location) {
  return clean(row.currentRelative ?? row.relative);
}
export function validLocation(path: string) {
  return (
    !!path &&
    !/^[a-z]:/i.test(path) &&
    !path.includes("\0") &&
    !path.split("/").some((part) => !part || part === "." || part === "..")
  );
}
// A return to the original path can leave only intermediate locations.
// Keep the host spelling: NFC or case folding is not a file identity.
export function pastPaths(row: Location) {
  const paths = new Set<string>();
  const current = currentPath(row);
  for (const raw of [row.relative, ...(row.priorRelatives ?? [])]) {
    const path = clean(raw);
    if (path !== current && validLocation(path)) paths.add(path);
  }
  return [...paths];
}
export function under(location: string, path: string) {
  return !path || location === path || location.startsWith(path + "/");
}
export function atPath(row: Location, path: string, past: boolean) {
  return past
    ? pastPaths(row).find((name) => under(name, path))
    : currentPath(row);
}
export function inLocation(row: Location, path: string, past = false) {
  const name = atPath(row, path, past);
  return name !== undefined && under(name, path);
}
// Only host supplied, one-to-one predecessor edges can join observations.
// A reused name, matching bytes or a copy alone never creates a relation.
export function connected(rows: Row[], id: number) {
  const live = new Map(rows.filter(liveVersion).map((r) => [r.id, r]));
  const parent = new Map<number, number>();
  const child = new Map<number, number | null>();
  for (const r of live.values()) {
    if (r.previous == null || r.previous >= r.id) continue;
    const earlier = live.get(r.previous);
    if (
      !earlier ||
      earlier.record.observation.format !== r.record.observation.format
    )
      continue;
    parent.set(r.id, earlier.id);
    child.set(earlier.id, child.has(earlier.id) ? null : r.id);
  }
  const group = new Set<number>();
  let first = id;
  while (parent.has(first)) {
    const prior = parent.get(first)!;
    if (child.get(prior) !== first) break;
    first = prior;
  }
  for (
    let current: number | null | undefined = first;
    current != null;
    current = child.get(current)
  )
    group.add(current);
  return group;
}
export function visible(rows: Row[], path: string, past = false) {
  return rows.filter((r) => inLocation(r, path, past));
}
export function analysisWarning(limits: readonly string[] = []) {
  return [
    limits.includes("format_unconfirmed") &&
      (limits.includes("encrypted")
        ? localize("log.encryptedFile")
        : limits.includes("unsupported")
          ? localize("log.structureUnverified")
          : localize("log.formatUnknown")),
    limits.includes("damaged") && localize("log.damagedFile"),
    limits.includes("limited") && localize("log.analysisLimitExceeded"),
  ]
    .filter(Boolean)
    .join(" · ");
}
export function analysisLimit(limits: readonly string[] = []) {
  return (
    analysisWarning(limits) ||
    (limits.includes("encrypted")
      ? localize("log.encryptedFile")
      : limits.includes("unsupported")
        ? localize("log.internalAnalysisUnavailable")
        : limits.includes("missing_basis")
          ? localize("log.previousAnalysisUnavailable")
          : limits.includes("gap")
            ? localize("log.trackingGap")
            : "")
  );
}
export function summary(row: Row) {
  return summaryDetail(row);
}
export function summaryDetail(
  { correction, previous, record: { observation: o } }: Row,
  badge?: "initial" | "modified" | "recording",
) {
  const warning = analysisLimit(o.limits);
  if (correction)
    return [
      correction === "linked"
        ? localize("log.linkCorrected")
        : localize("log.unlink"),
      localize("log.unknownComparison"),
      warning,
    ]
      .filter(Boolean)
      .join(" · ");
  // Saving a local version succeeds independently of content analysis.
  // Imported rows and corrected links cannot establish a first save.
  if (
    warning &&
    badge !== "initial" &&
    previous == null &&
    o.source === "local_snapshot" &&
    o.state === "baseline" &&
    o.limits?.includes("format_unconfirmed") &&
    (o.limits.includes("unsupported") || o.limits.includes("encrypted"))
  )
    return localize("log.firstSave") + " · " + warning;
  if (warning)
    return o.state === "changed" && badge !== "modified"
      ? localize("log.fileChanged") + warning
      : warning;
  if (o.format === "xlsx") {
    const delta = o.changes?.worksheets_net_change;
    const count = o.metrics?.worksheets;
    if (delta != null)
      return delta === 0
        ? localize("log.worksheetCountUnchanged")
        : localize("log.worksheets") +
            (delta > 0 ? "+" : "") +
            delta +
            localize("affix.items");
    if (count != null)
      return localize("log.worksheets") + count + localize("affix.items");
  }
  if (o.format === "pptx") {
    const delta = o.changes?.slides_net_change;
    const count = o.metrics?.slides;
    if (delta != null)
      return delta === 0
        ? localize("log.slideCountUnchanged")
        : localize("log.slides") +
            (delta > 0 ? "+" : "") +
            delta +
            localize("affix.items");
    if (count != null)
      return localize("log.slides") + count + localize("affix.items");
  }
  if (o.format === "tscn") {
    const delta = o.changes?.nodes_net_change;
    const count = o.metrics?.nodes;
    if (delta != null)
      return delta === 0
        ? localize("log.nodeCountUnchanged")
        : localize("log.nodes") +
            (delta > 0 ? "+" : "") +
            delta +
            localize("affix.items");
    if (count != null)
      return localize("log.nodes") + count + localize("affix.items");
  }
  if (o.format === "kra") {
    const changed = o.changes?.composite_changed;
    const seconds = o.metrics?.editor_seconds;
    const parts: string[] = [];
    if (changed != null)
      parts.push(
        changed
          ? localize("log.compositeChanged")
          : localize("log.compositeUnchanged"),
      );
    if (seconds != null) {
      const time = [
        Math.floor(seconds / 3600),
        Math.floor((seconds % 3600) / 60),
        seconds % 60,
      ]
        .map((n, i) =>
          n
            ? n +
              [localize("log.hr"), localize("log.min"), localize("log.s")][i]
            : "",
        )
        .filter(Boolean)
        .join(" ");
      parts.push(
        localize("log.editorTotal") + (time || localize("log.item0S")),
      );
    }
    if (parts.length) return parts.join(" · ");
  }
  if (o.format === "psd") {
    const n = o.changes?.layers_net_change;
    const mask = o.changes?.mask_changed;
    if (n != null)
      return (
        (n === 0
          ? localize("log.layerCountUnchanged")
          : badge === "recording"
            ? t(n > 0 ? "recording.layersAdded" : "recording.layersRemoved", {
                shown: String(Math.abs(n)),
              })
            : localize("log.layers") +
              (n > 0 ? "+" : "") +
              n +
              localize("affix.items")) +
        (mask == null
          ? ""
          : mask
            ? localize("log.maskChanged")
            : localize("log.maskUnchanged"))
      );
    if (o.metrics?.layers != null)
      return (
        localize("log.layers") + o.metrics.layers + localize("affix.items")
      );
  }
  if (o.format && o.format !== "docx" && o.format !== "hwpx") {
    if (
      (o.state === "baseline" && badge === "initial") ||
      (o.state === "changed" && badge === "modified")
    )
      return "";
    return o.state === "baseline"
      ? localize("log.firstSave")
      : o.state === "changed"
        ? localize("log.fileChanged2")
        : localize("log.savedVersion");
  }
  const plus = o.changes?.characters_added,
    minus = o.changes?.characters_removed;
  if (plus === 0 && minus === 0) return localize("log.textUnchanged");
  const parts = [
    plus && plus > 0 ? t("changes.added", { count: plus }) : "",
    minus && minus > 0 ? t("changes.removed", { count: minus }) : "",
  ].filter(Boolean);
  if (parts.length)
    return (
      localize(badge === "recording" ? "affix.recordingBody" : "affix.body") +
      parts.join(" · ")
    );
  if (o.state === "standalone" || o.state === "baseline") {
    const state =
      o.state === "standalone"
        ? localize("log.savedVersion")
        : badge === "initial"
          ? ""
          : localize("log.firstSave");
    const detail =
      o.metrics?.characters == null
        ? ""
        : t("log.textCount", { shown: String(o.metrics.characters) });
    return [state, detail].filter(Boolean).join(" · ");
  }
  return localize("log.versionChanged");
}
// The native state is a complete JSON snapshot. Reuse the previous array when
// only the queue changed, but never keep a stale measurement for the same ID.
function sameSnapshot(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (
    !a ||
    !b ||
    typeof a !== "object" ||
    typeof b !== "object" ||
    Array.isArray(a) !== Array.isArray(b)
  )
    return false;
  const keys = Object.keys(a);
  return (
    keys.length === Object.keys(b).length &&
    keys.every(
      (key) =>
        Object.hasOwn(b, key) &&
        sameSnapshot(Reflect.get(a, key), Reflect.get(b, key)),
    )
  );
}
export function merge(prev: Log, next: Log): Log {
  const latest = new Map<number, Row>();
  for (const row of next.rows) latest.set(row.id, row);
  const rows = Array.from(latest.values());
  const unchanged =
    rows.length === prev.rows.length &&
    rows.every((row, i) => sameSnapshot(prev.rows[i], row));
  return { pending: next.pending, rows: unchanged ? prev.rows : rows };
}

// A DOCX baseline carries a count. Subsequent observations usually store
// only a comparison. Never bridge a missing predecessor or an unknown gap.
export function metricSeries(
  rows: Row[],
  key: keyof NonNullable<Row["record"]["observation"]["metrics"]>,
) {
  const totals = new Map<number, number>();
  return rows.map((r) => {
    const o = r.record.observation;
    const direct = o.metrics?.[key];
    if (direct != null && Number.isSafeInteger(direct) && direct >= 0) {
      totals.set(r.id, direct);
      return direct;
    }
    if (
      key !== "characters" ||
      r.previous == null ||
      r.correction ||
      analysisLimit(o.limits) ||
      o.state !== "changed"
    )
      return undefined;
    const prior = totals.get(r.previous),
      added = o.changes?.characters_added,
      removed = o.changes?.characters_removed;
    if (
      prior == null ||
      added == null ||
      removed == null ||
      removed > prior ||
      added < 0 ||
      removed < 0
    )
      return undefined;
    const next = prior + added - removed;
    if (!Number.isSafeInteger(next)) return undefined;
    totals.set(r.id, next);
    return next;
  });
}

export function unionMs(sessions: Session[]) {
  const parts = sessions
    .flatMap((s) => s.parts)
    .filter((p) => p.kind === "running")
    .sort((a, b) => a.at - b.at);
  let end = 0,
    sum = 0;
  for (const p of parts) {
    sum += Math.max(0, p.to - Math.max(end, p.at));
    end = Math.max(end, p.to);
  }
  return sum;
}

/** Local-only comparison attached to an other-file change. Counts and
 * flags only; never part of a record, export or publication. */
export type LocalFileDetail = {
  detail_v2?: DetailV2;
  format: string;
  state: "unavailable" | "baseline" | "compared";
  reason?: string;
  metrics?: Record<string, number>;
  changes?: Record<string, number | boolean | string[]>;
};
/** Formats chosen for local detail in one project, and optional per-folder
 * candidate counts read from the existing index. */
export type LocalChoice = {
  formats: string[];
  candidates?: {
    folder: string;
    counts: Record<string, number>;
    examples: string[];
  }[];
};
