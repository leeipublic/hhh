import { t as localize } from "./i18n.js";
import { locale } from "./i18n.js";
import {
  analysisLimit,
  analysisWarning,
  clean,
  atPath,
  under,
  type LocalFileDetail,
  type Row,
} from "./log.js";

// Local read model. The only references back to the immutable snapshots are row IDs.
type ObservationStatus = "initial" | "modified" | "unknown";
type Structural = {
  detail?: Row["local_changes"];
  varied?: boolean;
  unit: "nodes" | "slides" | "worksheets" | "layers" | "composite";
  net: number;
  changed?: boolean;
};
type Change = Totals | Structural;
export type Observation = {
  project: string;
  file: string;
  branch: string;
  rule: string;
  relative: string;
  currentRelative?: string;
  priorRelatives?: string[];
  id: number;
  seq: number;
  revision: number;
  epoch: number;
  at: string | null; // wall clock including the observed offset
  kind: "baseline" | "save" | "move" | "rescan" | "historical";
  comparison?: { basis: number } & (
    | { added: number; removed: number }
    | Structural
  );
  format?: string;
  assignedDate?: string;
  status?: ObservationStatus;
  limit?: string;
};
type Totals = { added: number; removed: number; net: number };
export type Group = {
  file: string;
  status: ObservationStatus;
  limit?: string;
  changes: number;
  format?: string;
  ids: number[];
  revisions: number[];
  relative: string;
  kind: Observation["kind"];
  rule: string;
  total: Change | null;
};
type Section = "observed" | "historical" | "rescan" | "location";
export type Day = {
  day: string | null;
  source: Section;
  groups: Group[];
  // Opaque logical IDs never leave this project-local read model.
  files: string[];
  changedFiles: number;
  changes: number;
  formats: { format: string; change: Change | null }[];
  structures: Structural[];
  total: Totals | null;
};

export function activity(days: readonly Day[]) {
  const files = new Set<string>();
  const dates = new Set<string>();
  let changes = 0;
  for (const day of days) {
    if (!day.day || day.source !== "observed" || !day.changes) continue;
    dates.add(day.day);
    changes += day.changes;
    for (const id of day.files) files.add(id);
  }
  return { days: dates.size, files: files.size, changes };
}

function calendarDate(value?: string) {
  if (!value || !/^\d{4}-\d{2}-\d{2}$/.test(value) || value.startsWith("0000"))
    return null;
  const parsed = new Date(value);
  return Number.isFinite(parsed.getTime()) &&
    parsed.toISOString().startsWith(value)
    ? value
    : null;
}
// Parse the recorded offset, never the computer's current calendar. Normalize
// nanoseconds before passing the timestamp to WebKit.
function millis(at: string) {
  return Date.parse(at.replace(/\.(\d{3})\d+/, ".$1"));
}
function localDate(at: string | null) {
  if (
    !at ||
    !/^\d{4}-\d{2}-\d{2}T(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d{1,9})?(?:Z|[+-](?:[01]\d|2[0-3]):[0-5]\d)$/.test(
      at,
    ) ||
    !Number.isFinite(millis(at))
  )
    return null;
  return calendarDate(at.slice(0, 10));
}

export function rowTime(record: Row["record"]) {
  const source = record.observation.source;
  const stamp =
    source === "rescan"
      ? record.analyzed_at
      : source === "local_snapshot"
        ? record.observed_at
        : undefined;
  return stamp && localDate(stamp) ? stamp : undefined;
}

// The same local calendar day is checked by the caller. A fall-back in
// displayed wall time splits a group even if the UTC gap is short.
function closeInTime(a: string, b: string) {
  const secondsA = a.slice(11, 19),
    secondsB = b.slice(11, 19);
  if (secondsB < secondsA) return false;
  const gap = millis(b) - millis(a);
  if (gap < 0 || gap > 300000) return false;
  const fraction = (stamp: string) =>
    (stamp.match(/\.(\d+)/)?.[1] ?? "").padEnd(9, "0");
  if (secondsB === secondsA && fraction(b) < fraction(a)) return false;
  if (gap !== 0 && gap !== 300000) return true;
  const before = fraction(a).slice(3),
    after = fraction(b).slice(3);
  return gap === 0 ? after >= before : after < before;
}
function sameLocation(a: Observation, b: Observation) {
  const prior = a.priorRelatives ?? [],
    later = b.priorRelatives ?? [];
  return (
    a.relative === b.relative &&
    a.currentRelative === b.currentRelative &&
    prior.length === later.length &&
    prior.every((path, i) => path === later[i])
  );
}
function positive(value: number) {
  return Number.isSafeInteger(value) && value > 0;
}
function measure(row: Observation, previous?: Observation): Change | null {
  const c = row.comparison;
  if (
    row.kind !== "save" ||
    !c ||
    previous?.id !== c.basis ||
    previous.rule !== row.rule ||
    previous.format !== row.format ||
    !positive(previous.epoch) ||
    !positive(row.epoch) ||
    !positive(row.id) ||
    !positive(previous.id) ||
    !positive(row.seq) ||
    !positive(previous.seq) ||
    previous.seq >= row.seq ||
    !row.rule ||
    !row.file ||
    !row.branch
  )
    return null;
  if ("unit" in c) {
    if (
      !Number.isSafeInteger(c.net) ||
      (c.changed !== undefined && typeof c.changed !== "boolean") ||
      (c.unit === "composite" && (c.net !== 0 || c.changed === undefined))
    )
      return null;
    return { unit: c.unit, net: c.net, changed: c.changed, detail: c.detail };
  }
  if (![c.added, c.removed].every((n) => Number.isSafeInteger(n) && n >= 0))
    return null;
  return { added: c.added, removed: c.removed, net: c.added - c.removed };
}
function plus(a: Change, b: Change): Change | null {
  if ("unit" in a || "unit" in b) {
    if (
      !("unit" in a && "unit" in b) ||
      a.unit !== b.unit ||
      !Number.isSafeInteger(a.net + b.net)
    )
      return null;
    return {
      unit: a.unit,
      net: a.net + b.net,
      ...(a.varied || b.varied || a.net || b.net ? { varied: true } : {}),
      changed:
        a.changed || b.changed
          ? true
          : a.changed === false && b.changed === false
            ? false
            : undefined,
    };
  }
  const added = a.added + b.added,
    removed = a.removed + b.removed;
  return Number.isSafeInteger(added) && Number.isSafeInteger(removed)
    ? { added, removed, net: added - removed }
    : null;
}

// A run is a consecutive segment of one logical branch in one date
// section. The predecessor can be outside the selected range.
type Run = {
  source: Section;
  day: string | null;
  previous?: Observation;
  rows: Observation[];
};
type Measured = { groups: Group[]; changes: number };
type Cache = Map<number, { run: Run; measured: Measured }>;
function sameObservation(a?: Observation, b?: Observation) {
  if (!a || !b) return a === b;
  return (
    a.id === b.id &&
    a.seq === b.seq &&
    a.revision === b.revision &&
    a.project === b.project &&
    a.file === b.file &&
    a.branch === b.branch &&
    a.rule === b.rule &&
    a.epoch === b.epoch &&
    a.at === b.at &&
    a.format === b.format &&
    a.kind === b.kind &&
    a.status === b.status &&
    a.limit === b.limit &&
    a.assignedDate === b.assignedDate &&
    sameLocation(a, b) &&
    JSON.stringify(a.comparison) === JSON.stringify(b.comparison)
  );
}
function measureRun(run: Run, cache?: Cache): Measured {
  const { day, source, rows } = run;
  const key = rows[0].id;
  const prior = cache?.get(key);
  if (
    prior &&
    prior.run.source === source &&
    prior.run.day === day &&
    prior.run.rows.length === rows.length &&
    sameObservation(prior.run.previous, run.previous) &&
    rows.every((row, i) => sameObservation(row, prior.run.rows[i]))
  )
    return prior.measured;
  const groups: Group[] = [];
  let changes = 0;
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    const previous = i ? rows[i - 1] : run.previous;
    const total = day && source === "observed" ? measure(row, previous) : null;
    const changed = !!(
      total &&
      ("unit" in total
        ? total.net ||
          total.changed ||
          Object.values(total.detail ?? {}).some(Boolean)
        : total.added || total.removed)
    );
    if (changed) changes++;
    const tail = groups.at(-1);
    if (total && tail?.total) {
      const sum = plus(tail.total, total);
      if (sum) {
        if (changed) tail.changes++;
        tail.ids.push(row.id);
        tail.revisions.push(row.revision);
        tail.total = sum;
        continue;
      }
    }
    groups.push({
      file: row.file,
      status:
        row.status ??
        (row.kind === "baseline" ? "initial" : total ? "modified" : "unknown"),
      limit: row.limit,
      changes: changed ? 1 : 0,
      ids: [row.id],
      format: row.format,
      revisions: [row.revision],
      relative: row.relative,
      kind: source === "location" ? "move" : row.kind,
      rule: row.rule,
      total,
    });
  }
  const measured = { groups, changes };
  cache?.set(key, { run, measured });
  return measured;
}

export function summarize(
  input: readonly Observation[],
  project: string,
  path = "",
  past = false,
  selected?: ReadonlySet<number>,
  cache?: Cache,
): Day[] {
  const latest = new Map<number, Observation>();
  for (const row of input) {
    if (row.project !== project) continue;
    const known = latest.get(row.id);
    if (!known || known.revision < row.revision) latest.set(row.id, row);
  }
  type Bucket = {
    day: string | null;
    source: Section;
    runs: Run[];
  };
  const days = new Map<string, Bucket>();
  const heads = new Map<string, Observation>();
  const tails = new Map<string, Run>();
  const retained = new Set<number>();
  for (const row of [...latest.values()].sort(
    (a, b) => a.seq - b.seq || a.id - b.id,
  )) {
    const key = JSON.stringify([row.file, row.branch]);
    const previous = heads.get(key);
    const tail = tails.get(key);
    tails.delete(key);
    // A move separates groups but is not a new content version.
    if (row.kind !== "move" && row.kind !== "historical") heads.set(key, row);
    if (selected && !selected.has(row.id)) continue;
    const position = atPath(row, path, past);
    if (position === undefined || !under(position, path)) continue;
    const reference = past && position !== row.relative;
    const source: Section = reference
      ? "location"
      : row.kind === "historical" || row.kind === "rescan"
        ? row.kind
        : "observed";
    const day =
      source === "historical"
        ? calendarDate(row.assignedDate)
        : reference
          ? null
          : localDate(row.at);
    const section = source + "|" + day;
    const bucket: Bucket = days.get(section) ?? {
      day,
      source,
      runs: [],
    };
    days.set(section, bucket);
    const continuous =
      source === "observed" && day && row.kind === "save" && row.comparison;
    if (
      continuous &&
      tail &&
      tail.day === day &&
      previous &&
      sameLocation(previous, row) &&
      previous.epoch === row.epoch &&
      previous.rule === row.rule &&
      closeInTime(previous.at!, row.at!)
    ) {
      tail.rows.push(row);
      tails.set(key, tail);
    } else {
      const run = { day, source, previous, rows: [row] };
      bucket.runs.push(run);
      if (cache) retained.add(row.id);
      if (continuous) tails.set(key, run);
    }
  }
  if (cache)
    for (const id of cache.keys()) if (!retained.has(id)) cache.delete(id);
  return [...days.values()]
    .sort((a, b) =>
      a.day === b.day
        ? 0
        : a.day === null
          ? 1
          : b.day === null
            ? -1
            : a.day < b.day
              ? -1
              : 1,
    )
    .map(({ day, source, runs }) => {
      const changed = new Set<string>();
      let changes = 0;
      const groups = runs.flatMap((run) => {
        const result = measureRun(run, cache);
        if (result.changes) changed.add(run.rows[0].file);
        changes += result.changes;
        return result.groups;
      });

      // When two files alternate, order their groups by last observation.
      groups.sort(
        (a, b) =>
          latest.get(a.ids.at(-1)!)!.seq - latest.get(b.ids.at(-1)!)!.seq,
      );
      const totals = new Map<string, { rule: string; change: Change | null }>();
      if (day && source === "observed")
        for (const group of groups) {
          if (group.kind !== "save") continue;
          const format = group.format ?? "";
          const old = totals.get(format);
          const change = !old
            ? group.total
            : old.change && group.total && group.rule === old.rule
              ? plus(old.change, group.total)
              : null;
          totals.set(format, { rule: group.rule, change });
        }
      const formats = Array.from(totals, ([format, { change }]) => ({
        format,
        change,
      }));
      const text = formats.filter(
        (f) => !f.format || f.format === "docx" || f.format === "hwpx",
      );
      const single = text.length === 1 ? text[0].change : null;
      return {
        day,
        source,
        groups,
        changes,
        files: [...changed],
        changedFiles: changed.size,
        formats,
        total: single && "added" in single ? single : null,
        structures: formats.flatMap(({ change }) =>
          change && "unit" in change ? [change] : [],
        ),
      };
    });
}

// Details belong only to the local, validated pair. They are neither public
// payload fields nor absolute counts that can be carried across versions.
const detailLabels = () => ({
  nodes_repositioned: localize("formats.nodeMoves"),
  cell_styles_changed: localize("formats.cellStyles"),
  style_table_changed: localize("formats.styleTable"),
  worksheets_changed: localize("workSummary.changedSheets"),
  cell_values_changed: localize("workSummary.cellValuesChanged"),
  formulas_changed: localize("workSummary.formulasChanged"),
  cells_added: localize("workSummary.cellsAdded"),
  cells_removed: localize("workSummary.cellsDeleted"),
  slides_with_changed_text_runs: localize("workSummary.slidesWithTextChanges"),
  slide_moves: localize("workSummary.slidesMoved"),
  objects_moved: localize("workSummary.objectsMoved"),
  picture_parts_changed: localize("workSummary.embeddedImagesChanged"),
  slides_with_changed_object_counts: localize(
    "workSummary.slidesWithShapeOrObjectCountChanges",
  ),
});
const count = (n: unknown): n is number =>
  typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
function localDetail(row: Row) {
  const { format } = row.record.observation;
  const detail = row.local_changes;
  if (!detail) return;
  if (format === "psd" || format === "kra") {
    const result: NonNullable<Row["local_changes"]> = {};
    if (format === "psd") {
      if (typeof detail.composite_changed !== "boolean") return;
      result.composite_changed = detail.composite_changed;
    }
    // Only changed regions count: a zero must not mark the version changed.
    const { tiles_changed: changed, tiles_total: total } = detail;
    if (count(changed) && count(total) && changed > 0 && changed <= total)
      Object.assign(result, { tiles_changed: changed, tiles_total: total });
    if (Object.keys(result).length) return result;
    return;
  }
  const fields =
    format === "tscn"
      ? (["nodes_repositioned"] as const)
      : format === "xlsx"
        ? ([
            "style_table_changed",
            "cell_styles_changed",
            "worksheets_changed",
            "cell_values_changed",
            "formulas_changed",
            "cells_added",
            "cells_removed",
          ] as const)
        : format === "pptx"
          ? ([
              "slides_with_changed_text_runs",
              "slide_moves",
              "objects_moved",
              "picture_parts_changed",
              "slides_with_changed_object_counts",
            ] as const)
          : [];
  const result: NonNullable<Row["local_changes"]> = {};
  for (const field of fields) {
    const value = detail[field];
    if (value == null) continue;
    if (!Number.isSafeInteger(value) || value < 0) return;
    result[field] = value;
  }
  if (Object.keys(result).length) return result;
}
// "3 of 64 regions": where an image changed, never what it shows.
function regionText(changed: number, total: number) {
  const n = changed.toLocaleString(locale()),
    all = total.toLocaleString(locale());
  return localize("workSummary.regionsChanged", {
    count: total,
    n: String(n),
    all: String(all),
  });
}
// Only named, measured values reach the log. Totals on the first read
// and signed count differences on later saves have distinct meanings.
export function projectInspectionText(
  format: string | undefined,
  values: Record<string, number>,
) {
  if (!format || !["dwg", "blend", "ai", "clip", "prproj"].includes(format))
    return "";
  if (
    ![
      "cad_lines",
      "vertices",
      "painted_paths",
      "ai_layers",
      "layers",
      "timeline_video",
    ].some((key) => count(values[key]))
  )
    return "";
  return optionalText(values, true, false);
}
function optionalText(
  values: Record<string, unknown>,
  baseline: boolean,
  saved = true,
) {
  const totals: Record<string, string> = {
    page_links: localize("formats.links"),
    frames: localize("formats.frames"),
    image_cels: localize("formats.cels"),
    linked_cels: localize("formats.linked"),
    playback_ms: localize("formats.duration"),
    tags: localize("formats.tags"),
    palette_entries: localize("formats.palette"),
    layers: localize("workSummary.layers"),
    groups: localize("formats.groups"),
    pages: localize("formats.pages"),
    objects: localize("formats.objects"),
    characters: localize("workSummary.characters"),
    sections: localize("formats.sections"),
    functions: localize("formats.functions"),
    properties: localize("formats.properties"),
    resources: localize("formats.resources"),
    declared_tracks: localize("formats.tracks"),
    declared_items: localize("formats.items"),
    ai_layers: localize("formats.aiLayers"),
    ai_subpaths: localize("formats.aiSubpaths"),
    painted_paths: localize("formats.paintedPaths"),
    line_segments: localize("formats.lineSegments"),
    curve_segments: localize("formats.curveSegments"),
    fills: localize("formats.fills"),
    strokes: localize("formats.strokes"),
    text_runs: localize("formats.textRuns"),
    cad_lines: localize("formats.cadLines"),
    cad_circles: localize("formats.cadCircles"),
    cad_arcs: localize("formats.cadArcs"),
    cad_points: localize("formats.cadPoints"),
    cad_polylines: localize("formats.cadPolylines"),
    cad_inserts: localize("formats.cadInserts"),
    cad_texts: localize("formats.cadTexts"),
    cad_mtexts: localize("formats.cadMtexts"),
    vertices: localize("formats.vertices"),
    edges: localize("formats.edges"),
    faces: localize("formats.faces"),
    timeline_video_tracks: localize("formats.timelineVideoTracks"),
    timeline_audio_tracks: localize("formats.timelineAudioTracks"),
    timeline_video: localize("formats.timelineVideo"),
    timeline_audio: localize("formats.timelineAudio"),
    video_duration_ms: localize("formats.videoDurationMs"),
    audio_duration_ms: localize("formats.audioDurationMs"),
    layer_rows: localize("formats.layerRows"),
    external_chunks: localize("formats.chunks"),
    object_blocks: localize("formats.objectBlocks"),
    mesh_blocks: localize("formats.meshBlocks"),
    nonempty_sections: localize("formats.sections"),
    pdf_streams: localize("formats.streams"),
    sequence_elements: localize("formats.sequences"),
    video_elements: localize("formats.video"),
    audio_elements: localize("formats.audio"),
  };
  const edits: Record<string, string> = {
    ai_layer_name_differences: localize("formats.aiLayerNames"),
    ai_subpath_differences: localize("formats.aiSubpathDifferences"),
    layer_reorders: localize("formats.layerReorders"),
    clips_added: localize("formats.clipsAdded"),
    clips_removed: localize("formats.clipsRemoved"),
    track_mutes: localize("formats.trackMutes"),
    track_locks: localize("formats.trackLocks"),
    path_differences: localize("formats.pathDifferences"),
    text_runs_different: localize("formats.textRunsDifferent"),
    path_paint_changes: localize("formats.pathPaintChanges"),
    layers_renamed: localize("formats.layersRenamed"),
    opacity_changes: localize("formats.opacityChanges"),
    blend_mode_changes: localize("formats.blendModeChanges"),
    layers_moved: localize("formats.layersMoved"),
    rendered_layers_changed: localize("formats.renderedLayersChanged"),
    endpoints_changed: localize("formats.endpointsChanged"),
    centers_changed: localize("formats.centersChanged"),
    radii_changed: localize("formats.radiiChanged"),
    arc_angles_changed: localize("formats.arcAnglesChanged"),
    objects_rotated: localize("formats.objectsRotated"),
    objects_scaled: localize("formats.objectsScaled"),
    mesh_positions_changed: localize("formats.meshPositionsChanged"),
    vertex_groups_changed: localize("formats.vertexGroupsChanged"),
    vertex_positions_changed: localize("formats.vertexPositionsChanged"),
    clips_moved: localize("formats.clipsMoved"),
    clip_lengths_changed: localize("formats.clipLengthsChanged"),
    source_ranges_changed: localize("formats.sourceRangesChanged"),
    track_changes: localize("formats.trackChanges"),
    enable_changes: localize("formats.enableChanges"),
    page_moves: localize("formats.pagesMoved"),
    function_bodies_changed: localize("formats.bodies"),
    function_signatures_changed: localize("formats.signatures"),
    properties_changed: localize("formats.propertyEdits"),
    paragraph_moves: localize("workSummary.paragraphsMoved"),
    paragraph_edits: localize("workSummary.paragraphsEdited"),
    images_changed: localize("workSummary.embeddedImagesChanged"),
    hidden_images_changed: localize("formats.hidden"),
    visibility_changes: localize("formats.visibility"),
    parents_changed: localize("formats.parents"),
    styles_changed: localize("formats.styles"),
    sizes_changed: localize("formats.sizes"),
    objects_moved: localize("workSummary.objectsMoved"),
    track_volumes_changed: localize("formats.trackVolumes"),
    items_moved: localize("formats.moved"),
    length_changes: localize("formats.length"),
    sections_changed: localize("formats.sectionsChanged"),
  };
  const flags: Record<string, string> = {
    composite_changed: localize("workSummary.compositeChanged"),
    cel_pixels_changed: localize("formats.celPixels"),
    stream_data_changed: localize("formats.streamsChanged"),
    external_data_changed: localize("formats.chunksChanged"),
    block_data_changed: localize("formats.chunksChanged"),
    project_xml_changed: localize("formats.xml"),
  };
  const parts: string[] = [];
  let measured = false;
  // Prefer interpretable measurements when both saves have the same
  // structured coverage. Older rows retain their container summaries.
  const detail = [
    "ai_layers",
    "painted_paths",
    "layers",
    "cad_lines",
    "vertices",
    "timeline_video",
    "video_duration_ms",
    "audio_duration_ms",
    ...Object.keys(edits).filter((k) => k !== "sections_changed"),
  ].some((k) => Number.isSafeInteger(values[k]));
  const skip = new Set(
    detail
      ? [
          "layer_rows",
          "external_chunks",
          "pdf_streams",
          "nonempty_sections",
          "video_elements",
          "audio_elements",
          "sections_changed",
          "stream_data_changed",
          "external_data_changed",
          "block_data_changed",
          "project_xml_changed",
        ]
      : [],
  );
  for (const [key, label] of Object.entries(totals)) {
    if (skip.has(key)) continue;
    if (
      !baseline &&
      ["functions", "properties", "objects", "layers"].includes(key) &&
      values[key + "_added"] !== undefined &&
      values[key + "_removed"] !== undefined
    ) {
      const plus = values[key + "_added"],
        minus = values[key + "_removed"];
      if (count(plus) && count(minus)) {
        measured = true;
        if (plus || minus)
          parts.push(
            label +
              (plus ? " +" + plus.toLocaleString(locale()) : "") +
              (minus ? " −" + minus.toLocaleString(locale()) : ""),
          );
      }
      continue;
    }
    const v = values[key];
    if (
      typeof v !== "number" ||
      !Number.isSafeInteger(v) ||
      (baseline && v < 0)
    )
      continue;
    measured = true;
    if (!v) continue;
    const sign = baseline ? "" : v > 0 ? "+" : "−";
    const duration = key === "video_duration_ms" || key === "audio_duration_ms";
    const magnitude = Math.abs(v) / (duration ? 1000 : 1);
    const number =
      sign + magnitude.toLocaleString(locale(), { maximumFractionDigits: 3 });
    parts.push(
      label +
        " " +
        (duration
          ? localize("windowCapture.secondsS", { seconds: number })
          : number),
    );
  }
  if (!baseline) {
    for (const [key, label] of Object.entries(edits)) {
      const v = values[key];
      if (!skip.has(key) && count(v) && v > 0) {
        const size = values.vertex_group_size;
        const suffix =
          key === "vertex_groups_changed" && count(size) && size > 1
            ? " " +
              localize("formats.vertexGroupSize", {
                size: size.toLocaleString(locale()),
              })
            : "";
        parts.push(label + " " + v.toLocaleString(locale()) + suffix);
      }
    }
    for (const [key, label] of Object.entries(flags))
      if (!skip.has(key) && values[key] === 1) parts.push(label);
  }
  if (baseline && saved) parts.unshift(localize("workSummary.baselineSaved"));
  if (saved && !parts.length && measured) return localize("formats.noDelta");
  return parts.join(" · ");
}
// Optional analysis belongs to this device. It can qualify a version-only
// row in local views, never the public observation or an unrelated warning.
function versionOnly(row: Row) {
  const { source, state, limits } = row.record.observation;
  return (
    ((source === "local_snapshot" && row.detail_v2?.source === "live") ||
      (source === "rescan" && row.detail_v2?.source === "rescan")) &&
    (state === "baseline" || state === "changed") &&
    limits?.includes("format_unconfirmed") &&
    limits.includes("unsupported") &&
    limits.every(
      (limit) =>
        limit === "unsupported" ||
        limit === "format_unconfirmed" ||
        (limit === "baseline" && state === "baseline"),
    )
  );
}
export function localVersionDetail(row: Row) {
  const v = row.detail_v2;
  return versionOnly(row) &&
    v?.facts?.["optional_format_" + row.record.observation.format] === 1 &&
    !v.facts.optional_unavailable
    ? localDetailText(row)
    : "";
}

export function localDetailText(row: Row) {
  const v = row.detail_v2;
  const format = row.record.observation.format;
  if (
    format &&
    v?.facts?.["optional_format_" + format] === 1 &&
    !row.correction &&
    (row.previous ?? null) === v.basis
  ) {
    if (v.facts.optional_unavailable === 1)
      return localize("workSummary.containsUnsupportedContent");
    if (
      row.record.observation.limits?.includes("format_unconfirmed") &&
      !versionOnly(row)
    )
      return "";
    const baseline = v.facts.optional_baseline === 1;
    const state = row.record.observation.state;
    if (
      baseline
        ? row.previous != null || v.state !== "baseline" || state !== "baseline"
        : !row.previous ||
          v.state !== "compared" ||
          (state && state !== "changed")
    )
      return "";
    const metrics = Object.fromEntries(
      Object.entries(v.facts)
        .filter(([k]) => k.startsWith("optional_"))
        .map(([k, n]) => [k.slice(9), n]),
    );
    return optionalText(metrics, baseline);
  }
  if (
    v?.state === "compared" &&
    row.previous &&
    v.basis === row.previous &&
    !row.correction &&
    (format === "docx" || format === "hwpx")
  ) {
    const {
      bold_runs_delta: bold,
      paragraph_moves: m,
      paragraph_edits: e,
      edit_characters_added: added,
      edit_characters_removed: removed,
    } = v.facts;
    const moved = count(m) && m > 0 && m <= 10000;
    return [
      format === "docx" && Number.isSafeInteger(bold) && bold
        ? localize("formats.boldRuns") +
          " " +
          (bold > 0 ? "+" : "") +
          bold.toLocaleString(locale())
        : "",
      moved ? localize("workSummary.paragraphsMovedM", { m: String(m) }) : "",
      count(e) && e > 0 && e <= 10000
        ? localize("workSummary.paragraphsEditedE", { e: String(e) })
        : "",
      moved &&
      count(added) &&
      added <= 1000000 &&
      count(removed) &&
      removed <= 1000000
        ? localize("workSummary.excludingMovesAddedRemovedCharacters", {
            added: String(added),
            removed: String(removed),
          })
        : "",
    ]
      .filter(Boolean)
      .join(" · ");
  }
  const layers: string[] = [];
  if (
    v?.state === "compared" &&
    row.previous &&
    v.basis === row.previous &&
    !row.correction &&
    (format === "kra" || format === "psd")
  ) {
    for (const [field, label] of Object.entries({
      layers_added: localize("workSummary.layersAdded"),
      layers_removed: localize("workSummary.layersRemoved"),
      layers_renamed: localize("formats.layersRenamed"),
      layer_moves: localize("workSummary.layerOrderChanges"),
      visibility_changes: localize("workSummary.layerVisibilityChanges"),
      opacity_changes: localize("workSummary.opacityChanges"),
      layer_position_changes: localize("workSummary.layerPositionChanges"),
    })) {
      const n = v.facts[field];
      if (count(n) && n > 0 && n <= 10000)
        layers.push(label + " " + n + localize("affix.items"));
    }
  }
  const detail = localDetail(row);
  if (!detail) return layers.join(" · ");
  const regions =
    detail.tiles_total !== undefined
      ? regionText(detail.tiles_changed!, detail.tiles_total)
      : "";
  if (detail.composite_changed !== undefined || regions)
    return [
      detail.composite_changed === undefined
        ? ""
        : detail.composite_changed
          ? localize("workSummary.compositeChanged")
          : localize("workSummary.compositeUnchanged"),
      regions,
      ...layers,
    ]
      .filter(Boolean)
      .join(" · ");
  const labels = (
    Object.keys(detailLabels()) as (keyof ReturnType<typeof detailLabels>)[]
  )
    .filter((key) => detail[key])
    .map(
      (key) =>
        detailLabels()[key] +
        " " +
        detail[key]!.toLocaleString(locale()) +
        localize("affix.items"),
    );
  // The comparison method is a qualifier, never an activity count.
  const n = row.local_changes?.address_compared_sheets;
  const sheets = detail.worksheets_changed;
  if (
    format === "xlsx" &&
    count(n) &&
    n > 0 &&
    count(sheets) &&
    n <= sheets &&
    sheets <= 256
  )
    labels.push(
      n === sheets
        ? localize("workSummary.byCellAddress")
        : localize("workSummary.sheetAddresses", { count: n, n: String(n) }),
    );
  return labels.join(" · ");
}

// Local-only detail for other files (.txt, .md, .png, .svg). Each count is
// shown on its own so moved paragraphs are never read as rewritten text.
const fileCounts = () =>
  [
    ["paragraph_moves", localize("workSummary.paragraphsMoved")],
    ["paragraph_edits", localize("workSummary.paragraphsEdited")],
    ["paragraphs_added", localize("workSummary.paragraphsAdded")],
    ["paragraphs_removed", localize("workSummary.paragraphsDeleted")],
    ["paragraphs_undecided", localize("workSummary.paragraphsNotMatched")],
    ["sections_moved", localize("workSummary.sectionsMoved")],
    ["sections_edited", localize("workSummary.sectionTextEdited")],
    ["sections_renamed", localize("workSummary.headingsRenamed")],
    ["sections_added", localize("workSummary.sectionsAdded")],
    ["sections_removed", localize("workSummary.sectionsDeleted")],
    ["sections_undecided", localize("workSummary.sectionsNotMatched")],
    ["link_targets_changed", localize("workSummary.linkTargetsChanged")],
    ["elements_moved", localize("workSummary.elementsReordered")],
    ["elements_changed", localize("workSummary.elementsEdited")],
    ["elements_added", localize("workSummary.elementsAdded")],
    ["elements_removed", localize("workSummary.elementsDeleted")],
    ["elements_undecided", localize("workSummary.elementsNotMatched")],
  ] as const;
const fileFlags = () =>
  [
    ["line_endings_changed", localize("workSummary.lineEndingsChanged")],
    ["byte_order_mark_changed", localize("workSummary.byteOrderMarkChanged")],
    ["formatting_only", localize("workSummary.formattingOnly")],
    ["size_changed", localize("workSummary.canvasSizeChanged")],
    ["color_changed", localize("workSummary.colourDataChanged")],
  ] as const;
const unavailableText = (reason: string | undefined) =>
  ({
    binary: localize("workSummary.notATextFile"),
    unsupported_encoding: localize("workSummary.encodingIsNotUTF8"),
    animated_png: localize("workSummary.animatedPNG"),
    damaged: localize("workSummary.fileCouldnTBeRead"),
    limited: localize("workSummary.overTheSizeOrTimeLimit"),
  })[reason ?? ""] ?? localize("workSummary.containsUnsupportedContent");
export function localFileText(detail: LocalFileDetail | undefined) {
  if (!detail || typeof detail !== "object") return "";
  const prefix = localize("workSummary.detail") + " · ";
  if (detail.state === "unavailable")
    return prefix + unavailableText(detail.reason);
  if (
    ["cmc", "ase", "aseprite", "ora", "hwp", "sketch", "gd", "tres"].includes(
      detail.format,
    )
  ) {
    const text = optionalText(
      (detail.state === "baseline" ? detail.metrics : detail.changes) ?? {},
      detail.state === "baseline",
    );
    return text ? prefix + text : "";
  }
  if (detail.state === "baseline")
    return prefix + localize("workSummary.baselineSaved");
  const c = detail.changes;
  if (detail.state !== "compared" || !c) return "";
  if (c.identical === true) return prefix + localize("workSummary.sameContent");
  const parts: string[] = [];
  if (c.pixels_identical === true)
    parts.push(localize("workSummary.pixelsIdentical"));
  const lineOnly = c.text_identical === true && c.line_endings_changed === true;
  if (lineOnly) parts.push(localize("workSummary.lineEndingsOnly"));
  for (const [key, label] of fileFlags())
    if (c[key] === true && !(lineOnly && key === "line_endings_changed"))
      parts.push(label);
  if (count(c.characters_added) && count(c.characters_removed) && !lineOnly)
    parts.push(
      localize("workSummary.characters") +
        ` +${c.characters_added.toLocaleString(locale())} −${c.characters_removed.toLocaleString(locale())}`,
    );
  for (const [key, label] of fileCounts()) {
    const n = c[key];
    if (count(n) && n > 0) parts.push(label + " " + n.toLocaleString(locale()));
  }
  if (
    count(c.tiles_changed) &&
    count(c.tiles_total) &&
    c.tiles_total > 0 &&
    c.pixels_identical !== true
  )
    parts.push(regionText(c.tiles_changed, c.tiles_total));
  return parts.length ? prefix + parts.join(" · ") : "";
}

function comparison(row: Row): Observation["comparison"] {
  const { observation: o } = row.record,
    basis = row.previous;
  if (
    row.correction ||
    !basis ||
    o.source !== "local_snapshot" ||
    o.state !== "changed" ||
    !o.limits?.includes("local_comparison") ||
    o.limits.some((x) => x !== "local_comparison" && x !== "unavailable")
  )
    return;
  const c = o.changes;
  if (!c) return;
  switch (o.format) {
    case "docx":
    case "hwpx":
      if (c.characters_added != null && c.characters_removed != null)
        return {
          basis,
          added: c.characters_added,
          removed: c.characters_removed,
        };
      break;
    case "tscn":
      if (c.nodes_net_change != null)
        return { basis, unit: "nodes", net: c.nodes_net_change };
      break;
    case "xlsx":
      if (c.worksheets_net_change != null)
        return {
          basis,
          unit: "worksheets",
          net: c.worksheets_net_change,
          detail: localDetail(row),
        };
      break;
    case "pptx":
      if (c.slides_net_change != null)
        return {
          basis,
          unit: "slides",
          net: c.slides_net_change,
          detail: localDetail(row),
        };
      break;
    case "psd":
      if (c.layers_net_change != null)
        return {
          basis,
          unit: "layers",
          net: c.layers_net_change,
          changed: c.mask_changed,
          detail: localDetail(row),
        };
      break;
    case "kra":
      if (typeof c.composite_changed === "boolean")
        return {
          basis,
          unit: "composite",
          net: 0,
          changed: c.composite_changed,
          detail: localDetail(row),
        };
  }
}

// Scope the memo to one mounted work log. Complete IPC snapshots still
// require checking all predecessor edges, including removed branches.
export function createSummaryReader() {
  const cache: Cache = new Map();
  return (
    rows: readonly Row[],
    project: string,
    path = "",
    past = false,
    selected?: ReadonlySet<number>,
  ) => linkedDays(rows, project, path, past, selected, cache);
}

function revision(row: Row & { history_revision?: number }) {
  return row.history_revision ?? 0;
}
export function linkedDays(
  rows: readonly Row[],
  project: string,
  path = "",
  past = false,
  selected?: ReadonlySet<number>,
  cache?: Cache,
) {
  // Only a unique authenticated predecessor chain can represent a local file.
  // No inference from a name, path, matching bytes or historical suggestion.
  const latest = new Map<number, Row>();
  for (const row of rows) {
    const existing = latest.get(row.id);
    if (!existing || revision(existing) <= revision(row))
      latest.set(row.id, row);
  }
  const children = new Map<number, number | null>();
  for (const row of latest.values()) {
    if (
      row.previous != null &&
      row.record.observation.source !== "historical_import"
    )
      children.set(row.previous, children.has(row.previous) ? null : row.id);
  }
  const observed = new Map<number, Observation>();
  for (const row of [...latest.values()].sort((a, b) => a.id - b.id)) {
    const { id, relative, epoch, previous, record } = row;
    const { source, state, format, date } = record.observation;
    const analyzer = record.analyzer;
    const kind =
      source === "historical_import"
        ? "historical"
        : source === "rescan"
          ? "rescan"
          : state === "changed" || row.correction
            ? "save"
            : "baseline";
    const rule =
      !analysisWarning(record.observation.limits) &&
      !record.observation.limits?.some(
        (limit) => limit === "unsupported" || limit === "encrypted",
      ) &&
      (source === "local_snapshot" || source === "rescan") &&
      analyzer?.id === "hhh." + format &&
      analyzer.version
        ? analyzer.id + "@" + analyzer.version
        : "";
    const parent =
      previous != null && children.get(previous) === id
        ? observed.get(previous)
        : undefined;
    const confirmed =
      parent &&
      parent.kind !== "historical" &&
      (parent.currentRelative ?? parent.relative) ===
        clean(row.currentRelative ?? relative) &&
      parent.format === format &&
      Number.isSafeInteger(epoch) &&
      epoch !== undefined &&
      epoch > 0 &&
      Number.isSafeInteger(id) &&
      id > 0;
    // The host emits a changed local snapshot only after a hash mismatch.
    // An edited/forked link cannot establish which version changed.
    const status: ObservationStatus =
      row.correction || source !== "local_snapshot"
        ? "unknown"
        : state === "baseline" && previous == null
          ? "initial"
          : state === "changed" && confirmed
            ? "modified"
            : "unknown";
    observed.set(id, {
      status,
      limit: analysisLimit(record.observation.limits),
      project,
      file: confirmed ? parent.file : String(id),
      branch: "live",
      rule,
      relative: clean(relative),
      currentRelative: row.currentRelative && clean(row.currentRelative),
      priorRelatives: row.priorRelatives,
      id,
      seq: id,
      revision: revision(row),
      epoch: epoch ?? 0,
      at:
        source === "rescan"
          ? (record.analyzed_at ?? null)
          : source === "local_snapshot"
            ? (record.observed_at ?? null)
            : null,
      kind,
      format,
      assignedDate: [
        "creator_assigned",
        "document_modified",
        "filesystem",
      ].includes(record.observation.date_source ?? "")
        ? date
        : undefined,
      comparison: confirmed ? comparison(row) : undefined,
    });
  }
  return summarize(
    [...observed.values()],
    project,
    path,
    past,
    selected,
    cache,
  );
}

export function formatChange(change: Change | null) {
  if (!change) return "";
  if ("added" in change)
    return localize("workSummary.textChange", {
      added: change.added,
      removed: change.removed,
      net: (change.net > 0 ? "+" : "") + change.net.toLocaleString(locale()),
    });
  if (change.unit === "composite")
    return change.changed
      ? localize("workSummary.compositeChanged")
      : localize("workSummary.compositeUnchanged");
  const label = {
    layers: localize("workSummary.layers"),
    slides: localize("workSummary.slides"),
    worksheets: localize("workSummary.worksheets"),
    nodes: localize("workSummary.nodes"),
  }[change.unit];
  return (
    label +
    (change.net === 0 && !change.varied
      ? localize("workSummary.unchanged")
      : (change.net === 0 ? localize("workSummary.net") : " ") +
        (change.net > 0 ? "+" : "") +
        change.net.toLocaleString(locale()) +
        localize("affix.items")) +
    (change.changed ? localize("workSummary.maskChanged") : "")
  );
}

export type RegionGrid = { columns: number; rows: number; changed: number[] };
export function regionLabel(grid: RegionGrid, total: number, count: number) {
  const { columns, rows, changed } = grid;
  if (
    ![columns, rows].every((v) => Number.isInteger(v) && v > 0 && v <= 256) ||
    columns * rows !== total ||
    !Array.isArray(changed) ||
    changed.length !== count ||
    !count ||
    changed.some(
      (v, i) =>
        !Number.isInteger(v) ||
        v < 0 ||
        v >= total ||
        (i > 0 && v <= changed[i - 1]),
    )
  )
    return "";
  if (columns === 2 && rows === 2 && count === 1) {
    const pos = [
      localize("workSummary.topLeft"),
      localize("workSummary.topRight"),
      localize("workSummary.bottomLeft"),
      localize("workSummary.bottomRight"),
    ][changed[0]];
    return localize("workSummary.item1Of4RegionsChangedPos", {
      pos: String(pos),
    });
  }
  return regionText(count, total);
}
