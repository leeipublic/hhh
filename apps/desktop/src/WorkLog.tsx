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
  clean,
  type Row,
  type Project,
} from "./log";
import {
  localDetailText,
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

const events: Record<string, string> = {
  created: "생성",
  saved: "저장",
  edited: "편집",
  converted: "변환",
  copied: "복사",
  cropped: "자르기",
  filtered: "필터",
  formatted: "서식",
  resized: "크기 조정",
};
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
type LogProps = {
  page?: "all" | "stats";
  album?: LocalAlbum;
  jumpTo?: number;
  experimentalSuggestions?: boolean;
  inspection: boolean;
  positions: ScrollPositions;
  project: Project;
  path: string;
  past: boolean;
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
      '[aria-label="작업 이력"]',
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
            <span>기록 {scope}와 연결된 이력</span>
            <button onClick={() => change("location")}>
              위치별 기록으로 돌아가기
            </button>
          </>
        ) : (
          earlier && (
            <>
              <span>
                {scope === "location"
                  ? "이 폴더에서 저장한 기록"
                  : "이동 전 저장 기록 포함"}
              </span>
              <button
                onClick={() =>
                  change(scope === "location" ? "includeEarlier" : "location")
                }
              >
                {scope === "location"
                  ? "이동 전 기록 포함"
                  : "이 폴더에서 저장한 기록만"}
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
  const date = day.day?.replaceAll("-", ". ") ?? "날짜 미상";
  switch (day.source) {
    case "rescan":
      return "재검사 · " + date;
    case "historical":
      return "과거 기록 · " + date;
    case "location":
      return "이동 경로 · 새 저장 없음";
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
      aria-label={dateTitle(day) + " 일별 변화"}
    >
      <strong>
        저장 {stats.saves}건 · 최초 등록 {stats.initial}건 · 파일 내용 변경{" "}
        {stats.modified}건
      </strong>
      {day.changes > 0 && (
        <strong>
          분석으로 변경 확인 {day.changedFiles}개 · 변화 {day.changes}회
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
              "비교 미상 또는 기준 변경으로 합계 제외"}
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
        aria-label="작업 요약"
        onClick={() => setLimit(30)}
      >
        <span>작업</span> 요약
      </button>
      {limit > 0 && (
        <dialog
          ref={dialog}
          className={s.preview}
          aria-labelledby="work-summary"
          onClose={() => setLimit(0)}
        >
          <header>
            <h2 id="work-summary">작업 요약</h2>
            <button aria-label="닫기" onClick={() => dialog.current?.close()}>
              <Icon name="close" />
            </button>
          </header>
          {active.length ? (
            <strong className={s.counts}>
              활동 {totals.days}일 · 작업 파일{" "}
              {totals.unknown && !totals.files
                ? "미상"
                : totals.files + (totals.unknown ? "개 이상" : "개")}{" "}
              · 저장 {totals.saves}건
              <br />
              최초 등록 {totals.initial}건 · 파일 내용 변경 {totals.modified}건
              · 분석으로 확인된 변화 {totals.changes}회
              {totals.unknown > 0 && " · 분류 미상 " + totals.unknown + "건"}
            </strong>
          ) : (
            <p>확인된 변화가 없습니다.</p>
          )}
          <p className={s.notice}>
            활동일은 이 기기에서 저장본을 관측한 날입니다. 최초 등록은 처음
            관측한 저장본입니다. 파일 내용이 달라져도 분석한 항목은 같을 수
            있습니다. 재검사, 과거 기록과 날짜 미상 기록은 제외합니다.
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
                저장 {day.groups.reduce((n, group) => n + group.ids.length, 0)}
                건 · 분석으로 확인 {day.changes}회
              </span>
              <span className={s.signal}>기록 보기</span>
              <Icon name="arrow" />
            </button>
          ))}
          {limit < active.length && (
            <button onClick={() => setLimit(limit + 30)}>
              이전 날짜 더 보기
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
    ? "더 작은 작업본을 준비하세요."
    : limits.includes("damaged")
      ? "제작 프로그램에서 파일이 정상적으로 열리는지 확인하세요."
      : "파일 형식과 확장자가 일치하는지 확인하세요.";
  return (
    <details className={s.recheck}>
      <summary>다시 확인 방법</summary>
      <p>
        {check}{" "}
        {historical
          ? "수정한 파일을 과거 작업으로 다시 가져오세요."
          : tracking
            ? "변경한 파일을 다시 저장하면 새 저장본을 자동으로 확인합니다."
            : "추적을 시작한 뒤 변경한 파일을 다시 저장하세요."}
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
  const reader = useMemo(createSummaryReader, []);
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
  return (
    <>
      {props.page !== "all" && (
        <ActivityOverview
          web="기기 저장 전용"
          project={project}
          scope={
            typeof scope === "number"
              ? "연결된 이력"
              : (past ? "이전 위치 · " : "") + (path || "모든 파일")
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
          {selected ?? periods.find(([n]) => n === period)?.[1]} 기록만 보고
          있어요.
          <button
            onClick={() => {
              setPeriod(0);
              select(undefined);
            }}
          >
            전체 기간 보기
          </button>
        </div>
      ) : null}
      {props.page !== "stats" && (
        <Entries
          {...props}
          key={filter}
          rows={shown}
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
}: ScopedLog & {
  rows: Row[];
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

  const [comparing, compare] = useState<number>();
  const imported = editing == null ? undefined : byId.get(editing);
  useLayoutEffect(() => {
    if (analysis && (!inspection || !byId.has(analysis.row.id)))
      analyze(undefined);
  }, [analysis, inspection, byId]);
  const scroller = useRef<HTMLDivElement>(null);
  const follow = useRef(!pinned);
  const anchor = useRef<Anchor | undefined>(undefined);
  const [unseen, setUnseen] = useState(0);
  const key = JSON.stringify([project.id, path, past, scope, filter]);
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
  useLayoutEffect(() => {
    if (comparing != null && (!comparedGroup || !compared || !prior))
      compare(undefined);
  }, [comparing, comparedGroup, compared, prior]);
  const [start, setStart] = useState(
    () =>
      positions.get(key)?.start ??
      (pinned ? 0 : Math.max(0, entries.length - pageSize)),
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
      follow.current = saved.follow;
      read.current = saved.read;
      anchor.current = saved.anchor;
    }
    return () => {
      if ((follow.current || pinned) && !open.current.size && !bookmark.current)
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
          anchor: anchor.current,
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
    follow.current = true;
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
    if (follow.current && scroller.current)
      scroller.current.scrollTop = scroller.current.scrollHeight;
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
    const local = group.total && localDetailText(row);
    const warning = analysisWarning(r.observation.limits);
    const detail = reference
      ? "위치 이동 · 새 저장 없음"
      : group.status === "initial"
        ? summary(row).replace(/^첫 저장본( · )?/, "")
        : changed
          ? summary(row).replace(/^파일 변경( · )?/, "")
          : summary(row);
    const label = reference
      ? ""
      : historical
        ? "과거 기록"
        : group.kind === "rescan"
          ? "재검사"
          : row.correction
            ? "정정"
            : group.status === "initial"
              ? "최초 등록"
              : changed
                ? "파일 내용 변경"
                : "분류 미상";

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
            aria-label={"과거 기록 편집 · " + row.relative}
            title="작업일 및 이전 버전 편집"
            onClick={() => edit(row.id)}
          >
            과거
            <Icon name="arrow" />
          </button>
        ) : (
          <time
            dateTime={stamp}
            aria-label={
              reference
                ? "저장 당시 " + (stamp ?? "시간 미상")
                : stamp
                  ? undefined
                  : "시간 미상"
            }
          >
            {stamp?.slice(11, 16) ?? "—"}
          </time>
        )}
        {liveVersion(row) ? (
          <button
            data-action="edit"
            className={s.lineage}
            title={"이력 정정 · " + position}
            aria-label={"이력 정정 · " + position + " · 기록 " + row.id}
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
          {local && <span className={a.local}>기기 전용 · {local}</span>}
          {!reference && warning && (
            <Recovery
              limits={r.observation.limits!}
              historical={historical}
              tracking={project.tracking}
            />
          )}
          {reference && (
            <small className={s.location}>저장 당시 · {row.relative}</small>
          )}
          {(past || row.currentRelative) && (
            <small className={s.location}>
              {past
                ? "현재 위치 · " + currentPath(row)
                : "이전 위치 · " + row.relative}
            </small>
          )}
          {row.history?.length ? (
            <details>
              <summary>파일 내 편집 이력 · 기기 전용</summary>
              {row.history
                .map((event) => events[event])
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
                  장면 {frame.id} 보기
                </button>
                <button
                  data-action="favorite"
                  aria-pressed={frame.favorite}
                  onClick={() => album.favorite(frame.id)}
                >
                  {frame.favorite ? "★" : "☆"} 중요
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
              저장본 비교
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
              aria-label="현재 파일 분석"
              title="현재 파일 분석"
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
          <button
            data-action="save"
            aria-label="기록 내보내기"
            title="기록 내보내기"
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
        aria-label="작업 이력"
        role="region"
        tabIndex={0}
        ref={scroller}
        aria-keyshortcuts="Enter ArrowDown ArrowUp"
        aria-description="위아래 방향키로 기록을 탐색하고 Enter 키로 마지막에 선택한 기록으로 이동합니다."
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
              ? "조회 상태를 확인하세요."
              : "이 기간에 기록이 없습니다."}
          </p>
        )}
        {!rows.length && filter === "0" && (past || !project.pending) && (
          <p className={s.empty}>
            {path
              ? "이 위치에서 저장한 기록이 없습니다."
              : project.tracking
                ? "아직 저장한 작업 파일이 없습니다."
                : "작업 기록을 시작하면 이 폴더의 작업 기록이 쌓입니다."}
          </p>
        )}
        {first > 0 && (
          <button className={s.secondary} onClick={earlier}>
            이전 기록 더 보기
          </button>
        )}
        {entries.slice(first, last).map(({ day, group }, index) => {
          const id = group.ids[0];
          const many = group.ids.length > 1;
          const position = atPath(byId.get(id)!, path, past)!;
          const isOpen = expanded.has(id);
          const latest = Math.max(0, group.ids.length - pageSize);
          const from = Math.min(pages.get(id) ?? latest, latest);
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
                        저장 {group.ids.length}건 · 파일 내용 변경{" "}
                        {group.ids.length}건
                      </strong>
                      <span>
                        {time(id)}–{time(group.ids.at(-1)!)}
                      </span>
                      <span className={s.tally}>
                        {formatChange(group.total)}
                        {group.changes > 0 &&
                          " · 분석으로 확인된 변화 " + group.changes + "회"}
                      </span>
                      <span className={s.tally}>
                        {group.changes === group.ids.length
                          ? "첫 변화"
                          : "첫 기록"}{" "}
                        · {summary(byId.get(id)!)}
                        {localDetailText(byId.get(id)!) &&
                          " · 기기 전용 · " + localDetailText(byId.get(id)!)}
                      </span>
                    </button>
                  </div>
                )}
                {isOpen && latest > 0 && (
                  <div
                    className={s.pager}
                    role="group"
                    aria-label="저장본 페이지"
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
                      이전 저장본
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
                      다음 저장본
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
              다음 기록 보기
            </button>
            <button
              onClick={() => {
                end();
                focusLog();
              }}
            >
              최근 기록으로 이동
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
          {unseen > 0 ? "읽지 않은 작업 기록 " + unseen + "건" : ""}
        </span>
        {unseen > 0 && (
          <button
            className={s.fresh}
            onClick={() => {
              end();
              focusLog();
            }}
          >
            새 기록 {unseen}건 <Icon name="back" />
          </button>
        )}
      </div>
      {compared && prior && comparedGroup && (
        <CompareDialog
          project={project.id}
          scenes={scenes}
          group={comparedGroup}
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
    </>
  );
}
