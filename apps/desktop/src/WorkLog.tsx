import { t as localize, locale, language } from "./i18n.js";
import { matchingSave } from "./story";
import { useEffect, useRef, useMemo, useLayoutEffect, useState } from "react";
import {
  visible,
  analysisWarning,
  atPath,
  under,
  connected,
  currentPath,
  liveVersion,
  summary,
  summaryDetail,
  clean,
  type Row,
} from "./log";
import {
  localDetailText,
  localVersionDetail,
  createSummaryReader,
  formatChange,
  rowTime,
  type Day,
  type Group,
} from "./workSummary";
import { Pending } from "./Pending";
import { EditImport, EditLive } from "./Import";
import { inspect, Inspection } from "./Inspection";
import { Icon } from "./Icons";
import { useWorkLogParts, type WorkLogParts, type WorkView } from "./slots";
import s from "./work.module.css";
import {
  ActivityOverview,
  ObservationIcon,
  Thumbnail,
  CompareDialog,
  Values,
} from "./ActivityOverview";
import {
  activityRange,
  periods,
  storageActivity,
  localToday,
  type Period,
  indexScenes,
  type LocalAlbum,
} from "./activityRange";
import a from "./activity.module.css";

const events: () => Record<string, string> = () => ({
  created: localize("workLog.created"),
  saved: localize("workLog.saves"),
  edited: localize("workLog.edited"),
  converted: localize("workLog.converted"),
  copied: localize("workLog.copied"),
  cropped: localize("workLog.cropped"),
  filtered: localize("workLog.filtered"),
  formatted: localize("workLog.formatted"),
  resized: localize("workLog.resized"),
});
const pageSize = 200;
type Bookmark = { id: number; action: string; next?: number; prior?: number };
type Anchor = { id: string; offset: number };
export type ScrollPositions = Map<
  string,
  {
    expanded: Set<number>;
    pages: Map<number, number>;
    bookmark?: Bookmark;
    start: number;
    follow: boolean;
    top: number;
    read: Set<number>;
    anchor?: Anchor;
  }
>;

function firstVisible(el: HTMLElement) {
  const top = el.getBoundingClientRect().top;
  let start = 0,
    end = el.children.length;
  while (start < end) {
    const mid = Math.floor((start + end) / 2);
    if (el.children[mid].getBoundingClientRect().bottom <= top) start = mid + 1;
    else end = mid;
  }
  const row = el.children[start];
  const id = row?.getAttribute("data-row");
  return id ? { id, offset: row.getBoundingClientRect().top - top } : undefined;
}
type LogProps = WorkView & {
  page?: "all" | "stats";
  album?: LocalAlbum;
  jumpTo?: number;
  experimentalSuggestions?: boolean;
  inspection: boolean;
  positions: ScrollPositions;
  save: (id: number) => void;
  navigate: (path: string, past: boolean, anchor: number) => void;
};
type Scope = "location" | "includeEarlier" | number;
export function WorkLog(props: LogProps) {
  const [scope, setScope] = useState<Scope>("location");
  const { project, path, past } = props;
  const linked = typeof scope === "number";
  const panel = useRef<HTMLDivElement>(null);
  // Restore focus during the commit. A queued animation frame can steal
  // the next Enter key from an already focused row on a busy machine.
  const focusAfterChange = useRef(false);
  function change(next: Scope) {
    focusAfterChange.current = true;
    setScope(next);
  }
  useLayoutEffect(() => {
    if (!focusAfterChange.current) return;
    focusAfterChange.current = false;
    const history = panel.current?.parentElement?.querySelector(
      "[data-work-history]",
    );
    if (history instanceof HTMLElement) history.focus({ preventScroll: true });
  }, [scope]);
  const earlier = useMemo(
    () =>
      !past &&
      !!path &&
      project.rows.some(
        (row) =>
          currentPath(row).startsWith(path + "/") &&
          !under(clean(row.relative), path),
      ),
    [project.rows, path, past],
  );
  const ids = useMemo(() => {
    if (typeof scope === "number") return connected(project.rows, scope);
    if (earlier && scope === "location")
      return new Set(
        project.rows
          .filter((row) => under(clean(row.relative), path))
          .map((row) => row.id),
      );
  }, [scope, earlier, project.rows, path]);
  return (
    <>
      <div ref={panel} className={s.range} hidden={!linked && !earlier}>
        {linked ? (
          <>
            <span>
              {localize("workLog.record")} {scope}
              {localize("workLog.linkedHistory")}
            </span>
            <button onClick={() => change("location")}>
              {localize("workLog.returnToRecordsByLocation")}
            </button>
          </>
        ) : (
          earlier && (
            <>
              <span>
                {scope === "location"
                  ? localize("workLog.savesInThisFolder")
                  : localize("workLog.includingSavesBeforeMove")}
              </span>
              <button
                onClick={() =>
                  change(scope === "location" ? "includeEarlier" : "location")
                }
              >
                {scope === "location"
                  ? localize("workLog.includeEarlierRecords")
                  : localize("workLog.onlySavesInThisFolder")}
              </button>
            </>
          )
        )}
      </div>
      <PeriodLog
        {...props}
        key={scope}
        scope={scope}
        ids={ids}
        path={linked ? "" : path}
        past={!linked && past}
        view={change}
      />
    </>
  );
}
function dateTitle(day: Day) {
  const date =
    day.day && language() !== "ko"
      ? new Date(day.day).toLocaleDateString(locale(), { timeZone: "UTC" })
      : (day.day?.replaceAll("-", ". ") ?? localize("workLog.unknownDate"));
  switch (day.source) {
    case "rescan":
      return localize("workLog.rescan") + date;
    case "historical":
      return localize("workLog.pastWork") + date;
    case "location":
      return localize("workLog.movedPathNoNewSave");
    default:
      return date;
  }
}

function Daily({ day }: { day: Day }) {
  if (day.source !== "observed" || !day.day) return null;
  const stats = storageActivity([day]);
  return (
    <div
      className={s.daily}
      role="group"
      aria-label={dateTitle(day) + localize("workLog.dailyChanges")}
    >
      <strong>
        {localize("workLog.saves")} {stats.saves}
        {localize("workLog.firstSeen")} {stats.initial}
        {localize("workLog.contentChanges")} {stats.modified}
        {localize("affix.records")}
      </strong>
      {day.changes > 0 && (
        <strong>
          {localize("workLog.verifiedChanges")} {day.changedFiles}
          {localize("workLog.changes")} {day.changes}
          {localize("affix.times")}
        </strong>
      )}
      {day.formats.map(({ format, change }) => (
        <span key={format} className={change ? undefined : s.notice}>
          {format && format.toUpperCase() + " · "}
          {change
            ? formatChange(change)
            : stats.formats
                .find((item) => item.format === format)
                ?.limits.join(" · ") ||
              localize("workLog.excludedDueToAnUnknownComparisonOr")}
        </span>
      ))}
    </div>
  );
}

function WorkSummary({
  days,
  jump,
}: {
  days: Day[];
  jump: (day: Day) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [limit, setLimit] = useState(0);
  const active = useMemo(
    () =>
      days
        .filter(
          (day) =>
            day.day &&
            day.source === "observed" &&
            day.groups.some(
              (group) => group.kind === "save" || group.kind === "baseline",
            ),
        )
        .reverse(),
    [days],
  );
  const totals = useMemo(() => storageActivity(active), [active]);
  const opened = limit > 0;
  useLayoutEffect(() => {
    if (opened) dialog.current?.showModal();
  }, [opened]);
  if (!active.length && !limit) return null;
  return (
    <>
      <button
        className={s.summaryToggle}
        aria-haspopup="dialog"
        aria-label={localize("workLog.workSummary")}
        onClick={() => setLimit(30)}
      >
        <span>{localize("workLog.work")}</span> {localize("workLog.summary")}
      </button>
      {limit > 0 && (
        <dialog
          ref={dialog}
          className={s.preview}
          aria-labelledby="work-summary"
          onClose={() => setLimit(0)}
        >
          <header>
            <h2 id="work-summary">{localize("workLog.workSummary")}</h2>
            <button
              aria-label={localize("workLog.close")}
              onClick={() => dialog.current?.close()}
            >
              <Icon name="close" />
            </button>
          </header>
          {active.length ? (
            <strong className={s.counts}>
              {localize("workLog.active")} {totals.days}
              {localize("workLog.dFiles")}{" "}
              {totals.unknown && !totals.files
                ? localize("workLog.unknown")
                : totals.files +
                  (totals.unknown
                    ? localize("affix.atLeastItems")
                    : localize("affix.items"))}{" "}
              {localize("workLog.saves2")} {totals.saves}
              {localize("affix.records")}
              <br />
              {localize("workLog.firstSeen2")} {totals.initial}
              {localize("workLog.contentChanges")} {totals.modified}
              {localize("workLog.verifiedChanges2")} {totals.changes}
              {localize("affix.times")}
              {totals.unknown > 0 &&
                localize("workLog.unclassified") +
                  totals.unknown +
                  localize("affix.records")}
            </strong>
          ) : (
            <p>{localize("workLog.noVerifiedChanges")}</p>
          )}
          <p className={s.notice}>
            {localize("workLog.activeDaysAreDaysWhenSavesWere")}
          </p>
          {active.slice(0, limit).map((day) => (
            <button
              key={day.day}
              className={s.dayLink}
              onClick={() => {
                dialog.current?.close();
                jump(day);
              }}
            >
              <strong>{dateTitle(day)}</strong>
              <span>
                {localize("workLog.saves")}{" "}
                {day.groups.reduce((n, group) => n + group.ids.length, 0)}
                {localize("workLog.verified")} {day.changes}
                {localize("affix.times")}
              </span>
              <span className={s.signal}>
                {localize("workLog.viewRecords")}
              </span>
              <Icon name="arrow" />
            </button>
          ))}
          {limit < active.length && (
            <button onClick={() => setLimit(limit + 30)}>
              {localize("workLog.showEarlierDates")}
            </button>
          )}
        </dialog>
      )}
    </>
  );
}

function Recovery({
  limits,
  historical,
  tracking,
}: {
  limits: string[];
  historical: boolean;
  tracking: boolean;
}) {
  const check = limits.includes("limited")
    ? localize("workLog.prepareASmallerWorkingCopy")
    : limits.includes("damaged")
      ? localize("workLog.checkThatTheFileOpensInIts")
      : localize("workLog.checkThatTheFormatMatchesTheExtension");
  return (
    <details className={s.recheck}>
      <summary>{localize("workLog.howToRecheck")}</summary>
      <p>
        {check}{" "}
        {historical
          ? localize("workLog.importTheCorrectedFileAsPastWork")
          : tracking
            ? localize("workLog.saveYourChangesToAutomaticallyCheckThe")
            : localize("workLog.startTrackingAndSaveTheChangedFile")}
      </p>
    </details>
  );
}
type ScopedLog = LogProps & {
  scope: Scope;
  ids?: ReadonlySet<number>;
  view: (id: Scope) => void;
};

function PeriodLog(props: ScopedLog) {
  const { project, path, past, scope, ids } = props;
  const [period, setPeriod] = useState<Period>(0);
  const [selected, select] = useState<string>();
  // The host polls even while idle. Re-read the local date on wake and across
  // midnight, leaving a pinned day's contents unchanged.
  const [today, setToday] = useState(localToday);
  useEffect(() => {
    const refresh = () => setToday(localToday());
    const timer = window.setInterval(refresh, 15000);
    window.addEventListener("focus", refresh);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", refresh);
    };
  }, []);
  const rows = useMemo(
    () =>
      visible(project.rows, path, past).filter(
        (row) => !ids || ids.has(row.id),
      ),
    [project.rows, path, past, ids],
  );
  const reader = useMemo(createSummaryReader, [language()]);
  const days = useMemo(
    () => reader(project.rows, project.id, path, past, ids),
    [project.rows, project.id, path, past, ids, reader],
  );
  const range = useMemo(
    () => activityRange(days, period, today),
    [days, period, today],
  );
  const byId = useMemo(() => new Map(rows.map((row) => [row.id, row])), [rows]);
  const filtered = useMemo(
    () =>
      selected ? days.filter((day) => day.day === selected) : range.periodDays,
    [days, range, selected],
  );
  const shown = useMemo(
    () =>
      filtered === days
        ? rows
        : filtered.flatMap((day) =>
            day.groups.flatMap((group) => group.ids.map((id) => byId.get(id)!)),
          ),
    [filtered, days, rows, byId],
  );
  const duplicateNames = useMemo(() => {
    const names = new Map<string, string>();
    const duplicates = new Set<string>();
    for (const row of rows) {
      const position = atPath(row, path, past)!;
      const name = position.split("/").at(-1)!.normalize("NFC").toLowerCase();
      if (names.has(name) && names.get(name) !== position) duplicates.add(name);
      names.set(name, position);
    }
    return duplicates;
  }, [rows, path, past]);
  const filter = selected ?? String(period);
  const parts = useWorkLogParts({ project, byId });
  return (
    <>
      {props.page !== "all" && (
        <ActivityOverview
          web={parts.status ?? localize("workLog.storedLocallyOnly")}
          project={project}
          scope={
            typeof scope === "number"
              ? localize("workLog.linkedHistory2")
              : (past ? localize("workLog.previousLocation") : "") +
                (path || localize("workLog.allFiles"))
          }
          period={period}
          range={range}
          selected={selected}
          change={(next, date) => {
            setPeriod(next);
            select(date);
          }}
        />
      )}
      {props.page === "all" && (period || selected) ? (
        <div className={s.range}>
          {selected ?? periods().find(([n]) => n === period)?.[1]}{" "}
          {localize("workLog.recordsOnly")}
          <button
            onClick={() => {
              setPeriod(0);
              select(undefined);
            }}
          >
            {localize("workLog.showAllDates")}
          </button>
        </div>
      ) : null}
      {props.page !== "stats" && (
        <Entries
          {...props}
          key={filter}
          rows={shown}
          parts={parts}
          duplicateNames={duplicateNames}
          byId={byId}
          days={filtered}
          filter={filter}
          pinned={selected}
        />
      )}
    </>
  );
}

function Entries({
  reviewKey,
  jumpTo,
  album,
  experimentalSuggestions,
  inspection,
  positions,
  project,
  path,
  past,
  save,
  navigate,
  scope,
  view,
  rows,
  duplicateNames,
  byId,
  days,
  filter,
  pinned,
  parts,
}: ScopedLog & {
  rows: Row[];
  parts: WorkLogParts;
  duplicateNames: Set<string>;
  byId: Map<number, Row>;
  days: Day[];
  filter: string;
  pinned?: string;
}) {
  const [analysis, analyze] = useState<{
    row: Row;
    rows: readonly Row[];
    request: ReturnType<typeof inspect>;
  }>();
  const [editing, edit] = useState<number>();

  const [origin, setOrigin] = useState<number>();
  const displayed = useMemo(
    () =>
      rows.length === byId.size
        ? byId
        : new Map(rows.map((row) => [row.id, row])),
    [rows, byId],
  );
  const [comparing, compare] = useState<number>();
  const imported = editing == null ? undefined : byId.get(editing);
  useLayoutEffect(() => {
    if (analysis && (!inspection || !byId.has(analysis.row.id)))
      analyze(undefined);
  }, [analysis, inspection, byId]);
  const scroller = useRef<HTMLDivElement>(null);
  const review = reviewKey !== undefined;
  const follow = useRef(!review && !pinned);
  const jumpToEnd = useRef(false);
  const anchor = useRef<Anchor | undefined>(undefined);
  const [unseen, setUnseen] = useState(0);
  const key = JSON.stringify([
    project.id,
    path,
    past,
    scope,
    filter,
    reviewKey,
  ]);
  const [expanded, setExpanded] = useState(
    () => positions.get(key)?.expanded ?? new Set<number>(),
  );
  const entries = useMemo(
    () => days.flatMap((day) => day.groups.map((group) => ({ day, group }))),
    [days],
  );
  const compared = comparing == null ? undefined : byId.get(comparing);
  const prior = compared?.previous ? byId.get(compared.previous) : undefined;
  const comparedGroup = useMemo(
    () =>
      comparing == null
        ? undefined
        : entries.find(
            ({ group }) => group.total && group.ids.includes(comparing),
          )?.group,
    [entries, comparing],
  );
  // Move between existing adjacent comparisons only, never apply a delta
  // to a different baseline or cross a correction, branch or date boundary.
  const adjacent = (step: -1 | 1) => {
    if (!compared || !comparedGroup) return;
    const ids = comparedGroup.ids;
    const id = ids[ids.indexOf(compared.id) + step];
    const row = displayed.get(id);
    if (!row?.previous || !byId.has(row.previous)) return;
    if (step === -1 ? compared.previous === id : row.previous === compared.id)
      return () => compare(id);
  };
  useLayoutEffect(() => {
    if (comparing != null && (!comparedGroup || !compared || !prior))
      compare(undefined);
  }, [comparing, comparedGroup, compared, prior]);
  const [start, setStart] = useState(
    () =>
      positions.get(key)?.start ??
      (review || pinned ? 0 : Math.max(0, entries.length - pageSize)),
  );
  const [pages, setPages] = useState(
    () => positions.get(key)?.pages ?? new Map<number, number>(),
  );
  const memberPages = useRef(pages);
  function seekMember(id: number, from: number) {
    const next = new Map(memberPages.current);
    next.set(id, Math.max(0, from));
    memberPages.current = next;
    setPages(next);
  }
  const bookmark = useRef<Bookmark | undefined>(positions.get(key)?.bookmark);
  const active = useRef<HTMLElement | null>(null);
  const offset = useRef(start);
  const first = Math.min(start, Math.max(0, entries.length - pageSize));
  const last = Math.min(first + pageSize * 2, entries.length);
  const [destination, setDestination] = useState<number>();
  function jump(day: Day) {
    const index = entries.findIndex((entry) => entry.day === day);
    if (index < 0) return;
    follow.current = false;
    anchor.current = undefined;
    if (index < first || index >= last) {
      offset.current = index;
      setStart(index);
    }
    setDestination(day.groups[0].ids[0]);
  }
  useLayoutEffect(() => {
    if (destination === undefined) return;
    const el = scroller.current!;
    const target = el.querySelector<HTMLElement>(
      '[data-row="' + destination + '"] h2',
    );
    (target ?? el).focus({ preventScroll: true });
    target?.scrollIntoView({ block: "start" });
    anchor.current = firstVisible(el);
    setDestination(undefined);
  }, [destination]);
  const earlier = () => {
    offset.current = Math.max(0, first - pageSize);
    setStart(offset.current);
    follow.current = false;
    const el = scroller.current!;
    el.scrollTop = 0;
    el.focus({ preventScroll: true });
    anchor.current = undefined;
  };
  const open = useRef(expanded);
  const toggle = (id: number) => {
    const next = new Set(expanded);
    if (!next.delete(id)) next.add(id);
    open.current = next;
    setExpanded(next);
  };
  const read = useRef(new Set<number>());
  useLayoutEffect(() => {
    const el = scroller.current!;
    const saved = positions.get(key);
    if (pinned) {
      read.current = new Set(rows.map((row) => row.id));
      const title = el.querySelector("h2") ?? el;
      title.focus({ preventScroll: true });
    }
    if (saved) {
      el.scrollTop = saved.top;
      follow.current = !review && saved.follow;
      read.current = saved.read;
      anchor.current = saved.anchor;
    }
    return () => {
      if (
        !review &&
        (follow.current || pinned) &&
        !open.current.size &&
        !bookmark.current
      )
        positions.delete(key);
      else
        positions.set(key, {
          top: el.scrollTop,
          bookmark: bookmark.current,
          pages: memberPages.current,
          start: offset.current,
          expanded: open.current,
          follow: follow.current,
          read: read.current,
          anchor: review ? firstVisible(el) : anchor.current,
        });
    };
  }, [positions, key]);
  const focusLog = () => scroller.current?.focus({ preventScroll: true });
  const end = () => {
    if (last < entries.length) {
      offset.current = Math.max(0, entries.length - pageSize);
      setStart(offset.current);
    }
    if (memberPages.current.size) {
      const reset = new Map<number, number>();
      memberPages.current = reset;
      setPages(reset);
    }
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
    // An explicit jump may change pages. Scroll once after that commit
    // without opting a review into future tail updates.
    jumpToEnd.current = review && last < entries.length;
    follow.current = !review;
    read.current = new Set(rows.map((row) => row.id));
    setUnseen(0);
  };
  useLayoutEffect(() => {
    if (follow.current) return end();
    const el = scroller.current!;
    const saved = anchor.current;
    if (saved) {
      const row = el.querySelector('[data-row="' + saved.id + '"]');
      if (row)
        el.scrollTop +=
          row.getBoundingClientRect().top -
          el.getBoundingClientRect().top -
          saved.offset;
    }
    if (!review)
      setUnseen(rows.filter((row) => !read.current.has(row.id)).length);
  }, [rows]);
  // The active action can move to another group after an edit or a late
  // comparison. Resolve its observation ID in the new projection.
  const [reveal, setReveal] = useState<{ id: number; action?: string }>();
  function locate(id: number, action?: string) {
    const index = entries.findIndex(({ group }) => group.ids.includes(id));
    if (index < 0) return focusLog();
    const group = entries[index].group;
    const head = group.ids[0];
    follow.current = false;
    anchor.current = undefined;
    if (index < first || index >= last) {
      offset.current = Math.max(0, index - Math.floor(pageSize / 2));
      setStart(offset.current);
    }
    if (group.ids.length > 1 && action !== "group") {
      if (!expanded.has(head)) toggle(head);
      if (group.ids.length > pageSize)
        seekMember(
          head,
          Math.min(group.ids.indexOf(id), group.ids.length - pageSize),
        );
    }
    setReveal({ id, action });
  }
  useLayoutEffect(() => {
    if (jumpTo != null) locate(jumpTo);
  }, [jumpTo]);
  useLayoutEffect(() => {
    if (!reveal) return;
    const el = scroller.current!;
    const item =
      (reveal.action === "group"
        ? null
        : el.querySelector<HTMLElement>(
            '[data-observation="' + reveal.id + '"]',
          )) ?? el.querySelector<HTMLElement>('[data-row="' + reveal.id + '"]');
    if (reveal.action) {
      const button =
        item?.querySelector<HTMLElement>(
          '[data-action="' + reveal.action + '"]',
        ) ?? item?.querySelector<HTMLElement>("button");
      (button ?? el).focus({ preventScroll: true });
    }
    const target =
      reveal.action && el.contains(document.activeElement)
        ? document.activeElement
        : item;
    target?.scrollIntoView({ block: "nearest" });
    anchor.current = firstVisible(el);
    setReveal(undefined);
  }, [reveal]);
  useLayoutEffect(() => {
    const missing =
      (editing != null && !imported) ||
      (!!analysis && (!inspection || !byId.has(analysis.row.id)));
    if (missing) {
      edit(undefined);
    }
    const mark = bookmark.current;
    if (
      !mark ||
      (!missing &&
        (!active.current ||
          active.current.isConnected ||
          document.activeElement !== document.body))
    )
      return;
    active.current = null;
    const id = [mark.id, mark.next, mark.prior].find(
      (value) => value !== undefined && byId.has(value),
    );
    if (id === undefined) focusLog();
    else locate(id, mark.action);
  }, [project.rows, inspection]);
  useLayoutEffect(() => {
    if ((follow.current || jumpToEnd.current) && scroller.current) {
      jumpToEnd.current = false;
      scroller.current.scrollTop = scroller.current.scrollHeight;
    }
  }, [first, pages]);
  function remember(target: HTMLElement) {
    const element = target.closest<HTMLElement>(
      "[data-observation],[data-row]",
    );
    active.current = target;
    if (!element || !target.dataset.action) return;
    const id = Number(element.dataset.observation ?? element.dataset.row);
    const items = scroller.current!.querySelectorAll<HTMLElement>(
      "[data-observation],[data-action=group]",
    );
    const index = Array.from(items).indexOf(
      element.dataset.observation ? element : target,
    );
    const at = (i: number) =>
      Number(
        items[i]?.dataset.observation ??
          items[i]?.closest<HTMLElement>("[data-row]")?.dataset.row,
      ) || undefined;
    bookmark.current = {
      id,
      action: target.dataset.action,
      next: at(index + 1),
      prior: at(index - 1),
    };
  }
  function resume() {
    const mark = bookmark.current;
    if (mark) locate(mark.id, mark.action);
  }
  function displayName(position: string) {
    const parts = position.split("/");
    const name = parts.at(-1)!;
    return duplicateNames.has(name.normalize("NFC").toLowerCase())
      ? parts.slice(-2).join("/")
      : name;
  }
  const scenes = useMemo(
    () => indexScenes(project.id, album),
    [project.id, album],
  );
  const renderRow = (row: Row, group: Group) => {
    const r = row.record;
    const stamp = rowTime(r);
    const historical = r.observation.source === "historical_import";
    const position = atPath(row, path, past)!;
    const name = displayName(position);
    const reference = past && position !== clean(row.relative);
    const previous =
      group.total && row.previous ? byId.get(row.previous) : undefined;
    const changed = group.status === "modified";
    const version = !reference && !historical && localVersionDetail(row);
    const local =
      version ||
      (!reference &&
        !historical &&
        (group.total ||
          row.detail_v2?.facts?.["optional_format_" + group.format] === 1) &&
        localDetailText(row));
    const match = previous && matchingSave(row, displayed);
    const back = origin ? displayed.get(origin) : undefined;
    const warning = analysisWarning(r.observation.limits);
    const detail = reference
      ? localize("workLog.movedNoNewSave")
      : version &&
          (group.status === "initial" || changed || group.kind === "rescan")
        ? ""
        : summaryDetail(
            row,
            group.status === "initial"
              ? "initial"
              : changed
                ? "modified"
                : undefined,
          );
    const label = reference
      ? ""
      : historical
        ? localize("workLog.pastRecord")
        : group.kind === "rescan"
          ? localize("workLog.rescan2")
          : row.correction
            ? localize("workLog.correction")
            : group.status === "initial"
              ? localize("workLog.firstSeen2")
              : changed
                ? localize("workLog.contentChanges2")
                : localize("workLog.unclassified2");

    return (
      <div key={row.id} className={s.entry} data-observation={row.id}>
        <ObservationIcon
          format={group.format}
          kind={group.kind}
          changed={changed}
        />
        {historical ? (
          <button
            data-action="edit"
            className={s.past}
            aria-label={localize("workLog.editImportedRecord") + row.relative}
            title={localize("workLog.editWorkDateAndEarlierVersion")}
            onClick={() => edit(row.id)}
          >
            {localize("workLog.past")}
            <Icon name="arrow" />
          </button>
        ) : (
          <time
            dateTime={stamp}
            aria-label={
              reference
                ? localize("workLog.atSave") +
                  (stamp ?? localize("workLog.unknownTime"))
                : stamp
                  ? undefined
                  : localize("workLog.unknownTime")
            }
          >
            {stamp?.slice(11, 16) ?? "—"}
          </time>
        )}
        {liveVersion(row) ? (
          <button
            data-action="edit"
            className={s.lineage}
            title={localize("workLog.correctHistory") + position}
            aria-label={
              localize("workLog.correctHistory") +
              position +
              localize("workLog.record2") +
              row.id
            }
            onClick={(event) => {
              event.currentTarget.focus({ preventScroll: true });
              edit(row.id);
            }}
          >
            <span className={s.filename}>{name}</span>
            <Icon name="arrow" />
          </button>
        ) : (
          <span className={s.filename} title={position}>
            {name}
          </span>
        )}
        <div className={s.change}>
          {label && !detail.startsWith(label) && (
            <strong className={a.kind}>{label}</strong>
          )}
          {detail && <span>{detail}</span>}
          {local && (
            <span className={a.local}>
              {localize("workLog.localOnly")} {local}
            </span>
          )}
          {match && previous && (
            <button
              className={a.compare}
              data-action="intermediate"
              onClick={() => {
                setOrigin(row.id);
                locate(previous.id, "return");
              }}
            >
              {match === "same_pixels"
                ? localize("workLog.earlierCompositeMatches")
                : match === "same_body"
                  ? localize("workLog.earlierTextMatches")
                  : localize("workLog.earlierFileMatches")}{" "}
              · {localize("workLog.viewIntermediateSave")}
            </button>
          )}
          {back?.previous === row.id && matchingSave(back, displayed) && (
            <button
              className={a.compare}
              data-action="return"
              onClick={() => {
                setOrigin(undefined);
                locate(back.id, "intermediate");
              }}
            >
              <Icon name="back" />
              {localize("workLog.backToSave")}
            </button>
          )}
          {!reference && parts.note?.(row)}
          {!reference &&
            !version &&
            warning &&
            !r.observation.limits?.includes("encrypted") && (
              <Recovery
                limits={r.observation.limits!}
                historical={historical}
                tracking={project.tracking}
              />
            )}
          {reference && (
            <small className={s.location}>
              {localize("workLog.atSave2")} {row.relative}
            </small>
          )}
          {(past || row.currentRelative) && (
            <small className={s.location}>
              {past
                ? localize("workLog.currentLocation") + currentPath(row)
                : localize("workLog.previousLocation") + row.relative}
            </small>
          )}
          {row.history?.length ? (
            <details>
              <summary>
                {localize("workLog.editHistoryInFileLocalOnly")}
              </summary>
              {row.history
                .map((event) => events()[event])
                .filter(Boolean)
                .join(" → ")}
            </details>
          ) : null}
          {album &&
            !reference &&
            scenes.get(row.id)?.map((frame) => (
              <span className={a.frame} key={frame.id}>
                <button
                  data-action="scene"
                  onClick={() => album.open(frame.id)}
                >
                  <Thumbnail project={project.id} scene={frame.id} />
                  {localize("workLog.scene")} {frame.id}{" "}
                  {localize("workLog.view")}
                </button>
                <button
                  data-action="favorite"
                  aria-pressed={frame.favorite}
                  onClick={() => album.favorite(frame.id)}
                >
                  {frame.favorite ? "★" : "☆"} {localize("workLog.important")}
                </button>
              </span>
            ))}
          {previous && (
            <button
              className={a.compare}
              data-action="compare"
              onClick={(event) => {
                event.currentTarget.focus({ preventScroll: true });
                compare(row.id);
              }}
            >
              {localize("workLog.compareVersions")}
            </button>
          )}
          {previous && (
            <Values group={group} current={row} previous={previous} />
          )}
        </div>
        <div className={s.actions}>
          {inspection && !historical && (
            <button
              data-action="inspect"
              aria-label={localize("workLog.analyzeCurrentFile")}
              title={localize("workLog.analyzeCurrentFile")}
              onClick={() =>
                analyze({
                  row,
                  rows: project.rows,
                  request: inspect(project.id, row.id),
                })
              }
            >
              <svg
                aria-hidden="true"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.7"
                width="18"
                height="18"
              >
                <circle cx="10" cy="10" r="7" />
                <path d="m15 15 6 6M7 12V9m3 3V6m3 6v-2" />
              </svg>
            </button>
          )}
          {parts.action?.(row)}
          <button
            data-action="save"
            aria-label={localize("workLog.exportRecord")}
            title={localize("workLog.exportRecord")}
            onClick={() => save(row.id)}
          >
            <Icon name="save" />
          </button>
        </div>
      </div>
    );
  };
  return (
    <>
      <div
        className={s.history}
        data-work-history
        aria-label={localize("workLog.workHistory")}
        role="region"
        tabIndex={0}
        ref={scroller}
        aria-keyshortcuts="Enter ArrowDown ArrowUp"
        aria-description={localize("workLog.useUpAndDownArrowsToBrowse")}
        onFocusCapture={(e) => remember(e.target)}
        onBlurCapture={(e) => {
          if (
            e.relatedTarget instanceof HTMLElement &&
            !e.relatedTarget.closest("dialog")
          )
            active.current = null;
        }}
        onKeyDown={(e) => {
          if (
            (e.key === "ArrowUp" || e.key === "ArrowDown") &&
            e.target instanceof HTMLElement
          ) {
            const targets = Array.from(
              e.currentTarget.querySelectorAll<HTMLElement>(
                "[data-action=group],[data-observation]",
              ),
            );
            const here = e.target.closest<HTMLElement>(
              "[data-action=group],[data-observation]",
            );
            const i = here ? targets.indexOf(here) : -1;
            const next =
              targets[
                e.key === "ArrowDown"
                  ? i + 1
                  : i < 0
                    ? targets.length - 1
                    : i - 1
              ];
            if (next) {
              e.preventDefault();
              (next.matches("button")
                ? next
                : next.querySelector("button")
              )?.focus();
            }
          }
          if (e.key === "Escape" && e.target instanceof HTMLElement) {
            const item = e.target.closest<HTMLElement>("[data-row]");
            const button = item?.querySelector<HTMLElement>(
              '[data-action="group"][aria-expanded="true"]',
            );
            if (item && button) {
              e.preventDefault();
              e.stopPropagation();
              button.focus();
              toggle(Number(item.dataset.row));
            }
          }
          if (e.target === e.currentTarget && e.key === "Enter") {
            e.preventDefault();
            resume();
          }
        }}
        onScroll={(e) => {
          const el = e.currentTarget;
          const tail = entries.at(-1)?.group;
          const pinned =
            tail && expanded.has(tail.ids[0])
              ? pages.get(tail.ids[0])
              : undefined;
          follow.current =
            !review &&
            last === entries.length &&
            !(
              tail &&
              pinned !== undefined &&
              pinned + pageSize < tail.ids.length
            ) &&
            el.scrollHeight - el.scrollTop - el.clientHeight < 16;
          if (follow.current) {
            read.current = new Set(rows.map((row) => row.id));
            setUnseen(0);
          } else {
            const firstRow = firstVisible(el);
            anchor.current = firstRow;
            // Without a pinned page the tail window advances by one row on
            // every append, even when the reader is far from the bottom.
            if (firstRow && !memberPages.current.has(Number(firstRow.id))) {
              const start = el.querySelector<HTMLElement>(
                '[data-row="' + firstRow.id + '"]',
              )?.dataset.pageStart;
              if (start !== undefined)
                seekMember(Number(firstRow.id), Number(start));
            }
          }
        }}
      >
        {!rows.length && filter !== "0" && (
          <p className={s.empty}>
            {project.error
              ? localize("workLog.checkFilterSettings")
              : localize("workLog.noRecordsInThisPeriod")}
          </p>
        )}
        {!rows.length && filter === "0" && (past || !project.pending) && (
          <p className={s.empty}>
            {path
              ? localize("workLog.noSavesInThisLocation")
              : project.tracking
                ? localize("workLog.noSavedWorkFilesYet")
                : localize("workLog.startRecordingToSeeWorkInThis")}
          </p>
        )}
        {first > 0 && (
          <button className={s.secondary} onClick={earlier}>
            {localize("workLog.loadEarlierRecords")}
          </button>
        )}
        {entries.slice(first, last).map(({ day, group }, index) => {
          const id = group.ids[0];
          const many = group.ids.length > 1;
          const position = atPath(byId.get(id)!, path, past)!;
          const isOpen = expanded.has(id);
          const latest = Math.max(0, group.ids.length - pageSize);
          const from = Math.min(pages.get(id) ?? (review ? 0 : latest), latest);
          const to = Math.min(group.ids.length, from + pageSize);
          const time = (id: number) => {
            const r = byId.get(id)!.record;
            return rowTime(r)?.slice(11, 16);
          };
          return (
            <div
              key={id}
              data-row={id}
              data-page-start={
                isOpen && group.ids.length >= pageSize ? from : undefined
              }
            >
              {(index === 0 || entries[first + index - 1].day !== day) && (
                <>
                  <h2 className={s.date} tabIndex={-1}>
                    {dateTitle(day)}
                  </h2>
                  <Daily day={day} />
                </>
              )}
              <div
                className={a.trail}
                data-last={entries[first + index + 1]?.day !== day}
              >
                {many && (
                  <div className={a.bundle}>
                    <ObservationIcon
                      format={group.format}
                      kind={group.kind}
                      changed={group.status === "modified"}
                    />
                    <button
                      data-action="group"
                      aria-keyshortcuts={isOpen ? "Escape" : undefined}
                      className={s.group + " " + s.twist}
                      aria-expanded={isOpen}
                      onClick={() => toggle(id)}
                      title={position}
                    >
                      <Icon name="arrow" />
                      <span className={s.filename}>
                        {displayName(position)}
                      </span>
                      <strong>
                        {localize("workLog.saves")} {group.ids.length}
                        {localize("workLog.contentChanges")} {group.ids.length}
                        {localize("affix.records")}
                      </strong>
                      <span>
                        {time(id)}–{time(group.ids.at(-1)!)}
                      </span>
                      <span className={s.tally}>
                        {formatChange(group.total)}
                        {group.changes > 0 &&
                          localize("workLog.verifiedChanges3") +
                            group.changes +
                            localize("affix.times")}
                      </span>
                      <span className={s.tally}>
                        {group.changes === group.ids.length
                          ? localize("workLog.firstChange")
                          : localize("workLog.firstRecord")}{" "}
                        · {summary(byId.get(id)!)}
                        {localDetailText(byId.get(id)!) &&
                          localize("workLog.localOnly2") +
                            localDetailText(byId.get(id)!)}
                      </span>
                    </button>
                  </div>
                )}
                {isOpen && latest > 0 && (
                  <div
                    className={s.pager}
                    role="group"
                    aria-label={localize("workLog.versionsPage")}
                  >
                    <button
                      aria-disabled={!from}
                      onClick={() => {
                        if (from) {
                          follow.current = false;
                          seekMember(id, from - pageSize);
                        }
                      }}
                    >
                      {localize("workLog.earlierVersions")}
                    </button>
                    <span aria-live="polite" aria-atomic="true">
                      {from + 1}–{to} / {group.ids.length}
                    </span>
                    <button
                      aria-disabled={from >= latest}
                      onClick={() => {
                        if (from < latest) {
                          follow.current = false;
                          seekMember(id, Math.min(latest, from + pageSize));
                        }
                      }}
                    >
                      {localize("workLog.laterVersions")}
                    </button>
                  </div>
                )}
                {(!many || isOpen) &&
                  group.ids
                    .slice(from, to)
                    .map((id) => renderRow(byId.get(id)!, group))}
              </div>
            </div>
          );
        })}
        {last < entries.length && (
          <div className={s.pager}>
            <button
              onClick={() => {
                offset.current = first + pageSize;
                setStart(offset.current);
                focusLog();
                scroller.current!.scrollTop = 0;
                anchor.current = undefined;
              }}
            >
              {localize("workLog.viewNextRecord")}
            </button>
            <button
              onClick={() => {
                end();
                focusLog();
              }}
            >
              {localize("workLog.jumpToRecentRecords")}
            </button>
          </div>
        )}
      </div>
      <div className={s.pending}>
        <WorkSummary days={days} jump={jump} />
        {!past && typeof scope !== "number" && (
          <Pending project={project} path={path} returnToLog={focusLog} />
        )}
        <span className={s.signal} aria-live="polite" aria-atomic="true">
          {unseen > 0
            ? localize("workLog.unreadRecords") +
              unseen +
              localize("affix.records")
            : ""}
        </span>
        {unseen > 0 && (
          <button
            className={s.fresh}
            onClick={() => {
              end();
              focusLog();
            }}
          >
            {localize("workLog.newRecords")} {unseen}
            {localize("affix.records")} <Icon name="back" />
          </button>
        )}
      </div>
      {compared && prior && comparedGroup && (
        <CompareDialog
          project={project.id}
          scenes={scenes}
          group={comparedGroup}
          older={adjacent(-1)}
          newer={adjacent(1)}
          current={compared}
          previous={prior}
          close={() => compare(undefined)}
        />
      )}
      {inspection && analysis && (
        <Inspection
          request={analysis.request}
          referencesCurrent={analysis.rows === project.rows}
          filename={analysis.row.currentRelative ?? analysis.row.relative}
          close={() => analyze(undefined)}
        />
      )}
      {imported &&
        (liveVersion(imported) ? (
          <EditLive
            key={imported.id}
            navigate={(location, old) => {
              edit(undefined);
              if (typeof scope === "number") view("location");
              navigate(location, old, imported.id);
            }}
            view={
              typeof scope === "number" ? undefined : () => view(imported.id)
            }
            row={imported}
            project={project}
            close={() => edit(undefined)}
          />
        ) : (
          <EditImport
            key={project.id + "/" + imported.id}
            experimentalSuggestions={experimentalSuggestions}
            row={imported}
            project={project}
            close={() => edit(undefined)}
          />
        ))}
      {parts.after}
    </>
  );
}
