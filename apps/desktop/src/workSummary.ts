import { tr, locale } from "./i18n.js";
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
  worksheets_changed: tr("변경된 시트", "Changed sheets"),
  cell_values_changed: tr("셀 값 변경", "Cell values changed"),
  formulas_changed: tr("수식 변경", "Formulas changed"),
  cells_added: tr("셀 추가", "Cells added"),
  cells_removed: tr("셀 삭제", "Cells deleted"),
  slides_with_changed_text_runs: tr(
    "문구가 달라진 슬라이드",
    "Slides with text changes",
  ),
  slide_moves: tr("슬라이드 이동", "Slides moved"),
  objects_moved: tr("개체 이동", "Objects moved"),
  picture_parts_changed: tr("그림 파일 변경", "Embedded images changed"),
  slides_with_changed_object_counts: tr(
    "도형·개체 수가 달라진 슬라이드",
    "Slides with shape or object count changes",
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
    format === "xlsx"
      ? ([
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
  return tr(
    `${all}개 구역 중 ${n}개 변경`,
    `${n} of ${all} ${total === 1 ? "region" : "regions"} changed`,
  );
}
export function localDetailText(row: Row) {
  const v = row.detail_v2;
  const format = row.record.observation.format;
  if (
    v?.state === "compared" &&
    row.previous &&
    v.basis === row.previous &&
    !row.correction &&
    (format === "docx" || format === "hwpx")
  ) {
    const {
      paragraph_moves: m,
      paragraph_edits: e,
      edit_characters_added: added,
      edit_characters_removed: removed,
    } = v.facts;
    const moved = count(m) && m > 0 && m <= 10000;
    return [
      moved ? tr(`문단 ${m}개 이동`, `Paragraphs moved · ${m}`) : "",
      count(e) && e > 0 && e <= 10000
        ? tr(`문단 ${e}개 수정`, `Paragraphs edited · ${e}`)
        : "",
      moved &&
      count(added) &&
      added <= 1000000 &&
      count(removed) &&
      removed <= 1000000
        ? tr(
            `이동 제외 +${added}자 −${removed}자`,
            `Excluding moves +${added} −${removed} characters`,
          )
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
      layers_added: tr("레이어 추가", "Layers added"),
      layers_removed: tr("레이어 삭제", "Layers removed"),
      layer_moves: tr("레이어 순서 변경", "Layer order changes"),
      visibility_changes: tr("레이어 표시 변경", "Layer visibility changes"),
      opacity_changes: tr("불투명도 변경", "Opacity changes"),
      layer_position_changes: tr("레이어 위치 변경", "Layer position changes"),
    })) {
      const n = v.facts[field];
      if (count(n) && n > 0 && n <= 10000)
        layers.push(label + " " + n + tr("개", ""));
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
          ? tr("합성 이미지 변경", "Composite changed")
          : tr("합성 이미지 동일", "Composite unchanged"),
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
        tr("개", ""),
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
        ? tr("셀 주소 기준", "By cell address")
        : tr(
            `${n}개 시트는 셀 주소 기준`,
            `${n} ${n === 1 ? "sheet" : "sheets"} by cell address`,
          ),
    );
  return labels.join(" · ");
}

// Local-only detail for other files (.txt, .md, .png, .svg). Each count is
// shown on its own so moved paragraphs are never read as rewritten text.
const fileCounts = () =>
  [
    ["paragraph_moves", tr("문단 이동", "Paragraphs moved")],
    ["paragraph_edits", tr("문단 수정", "Paragraphs edited")],
    ["paragraphs_added", tr("문단 추가", "Paragraphs added")],
    ["paragraphs_removed", tr("문단 삭제", "Paragraphs deleted")],
    ["paragraphs_undecided", tr("대응 보류 문단", "Paragraphs not matched")],
    ["sections_moved", tr("구역 이동", "Sections moved")],
    ["sections_edited", tr("구역 본문 수정", "Section text edited")],
    ["sections_renamed", tr("제목 변경", "Headings renamed")],
    ["sections_added", tr("구역 추가", "Sections added")],
    ["sections_removed", tr("구역 삭제", "Sections deleted")],
    ["sections_undecided", tr("대응 보류 구역", "Sections not matched")],
    ["link_targets_changed", tr("링크 대상 변경", "Link targets changed")],
    ["elements_moved", tr("요소 순서 이동", "Elements reordered")],
    ["elements_changed", tr("요소 수정", "Elements edited")],
    ["elements_added", tr("요소 추가", "Elements added")],
    ["elements_removed", tr("요소 삭제", "Elements deleted")],
    ["elements_undecided", tr("대응 보류 요소", "Elements not matched")],
  ] as const;
const fileFlags = () =>
  [
    ["line_endings_changed", tr("줄바꿈 방식 변경", "Line endings changed")],
    ["byte_order_mark_changed", tr("BOM 변경", "Byte order mark changed")],
    ["formatting_only", tr("서식만 변경", "Formatting only")],
    ["size_changed", tr("캔버스 크기 변경", "Canvas size changed")],
    ["color_changed", tr("색 정보 변경", "Colour data changed")],
  ] as const;
const unavailableText = (reason: string | undefined) =>
  ({
    binary: tr("텍스트 파일이 아니에요", "Not a text file"),
    unsupported_encoding: tr(
      "UTF-8이 아닌 인코딩이에요",
      "Encoding is not UTF-8",
    ),
    animated_png: tr("움직이는 PNG예요", "Animated PNG"),
    damaged: tr("파일을 읽을 수 없어요", "File couldn’t be read"),
    limited: tr("크기나 시간 한도를 넘었어요", "Over the size or time limit"),
  })[reason ?? ""] ??
  tr("허용하지 않는 구성이 있어요", "Contains unsupported content");
export function localFileText(detail: LocalFileDetail | undefined) {
  if (!detail || typeof detail !== "object") return "";
  const prefix = tr("상세 비교", "Detail") + " · ";
  if (detail.state === "unavailable")
    return prefix + unavailableText(detail.reason);
  if (detail.state === "baseline")
    return prefix + tr("기준 저장", "Baseline saved");
  const c = detail.changes;
  if (detail.state !== "compared" || !c) return "";
  if (c.identical === true) return prefix + tr("내용 동일", "Same content");
  const parts: string[] = [];
  if (c.pixels_identical === true)
    parts.push(tr("픽셀 동일", "Pixels identical"));
  const lineOnly = c.text_identical === true && c.line_endings_changed === true;
  if (lineOnly) parts.push(tr("줄바꿈만 변경", "Line endings only"));
  for (const [key, label] of fileFlags())
    if (c[key] === true && !(lineOnly && key === "line_endings_changed"))
      parts.push(label);
  if (count(c.characters_added) && count(c.characters_removed) && !lineOnly)
    parts.push(
      tr("글자", "Characters") +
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
    return (
      tr("본문 ", "Text ") +
      change.added.toLocaleString(locale()) +
      tr("자 추가 · ", " chars added · ") +
      change.removed.toLocaleString(locale()) +
      tr("자 삭제 · 순증감 ", " chars deleted · Net ") +
      (change.net > 0 ? "+" : "") +
      change.net.toLocaleString(locale()) +
      tr("자", " chars")
    );
  if (change.unit === "composite")
    return change.changed
      ? tr("합성 이미지 변경", "Composite changed")
      : tr("합성 이미지 동일", "Composite unchanged");
  const label = {
    layers: tr("레이어", "Layers"),
    slides: tr("슬라이드", "Slides"),
    worksheets: tr("워크시트", "Worksheets"),
    nodes: tr("노드", "Nodes"),
  }[change.unit];
  return (
    label +
    (change.net === 0 && !change.varied
      ? tr(" 수 동일", " unchanged")
      : (change.net === 0 ? tr(" 순증감 ", " net ") : " ") +
        (change.net > 0 ? "+" : "") +
        change.net.toLocaleString(locale()) +
        tr("개", "")) +
    (change.changed ? tr(" · 마스크 변경", " · Mask changed") : "")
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
      tr("왼쪽 위", "top left"),
      tr("오른쪽 위", "top right"),
      tr("왼쪽 아래", "bottom left"),
      tr("오른쪽 아래", "bottom right"),
    ][changed[0]];
    return tr(`4구역 중 ${pos} 1곳 변경`, `1 of 4 regions changed, ${pos}`);
  }
  return regionText(count, total);
}
