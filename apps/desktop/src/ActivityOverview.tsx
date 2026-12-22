import { invoke } from "@tauri-apps/api/core";
import { tr, displayDate, locale } from "./i18n.js";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { Icon } from "./Icons";
import { type Project, type Row, summary } from "./log";
import {
  formatChange,
  localDetailText,
  regionLabel,
  type RegionGrid,
  rowTime,
  type Group,
} from "./workSummary";
import {
  activityRange,
  comparedValues,
  periods,
  type Period,
} from "./activityRange";
import { ImageView } from "./SceneAlbum";
import s from "./work.module.css";
import a from "./activity.module.css";

type Overview = {
  web: string;
  project: Project;
  scope: string;
  period: Period;
  range: ReturnType<typeof activityRange>;
  selected?: string;
  change: (period: Period, selected?: string) => void;
};
export function ActivityOverview({
  web,
  project,
  scope,
  period,
  range,
  selected,
  change,
}: Overview) {
  const { stats, bars } = range;
  const peak = Math.max(...bars.map((bar) => bar.saves));
  const [point, setPoint] = useState<string>();
  const cursor = bars.find((b) => b.date === point) ?? bars.at(-1)!;
  const [collapsed, collapse] = useState(
    () => window.matchMedia("(max-width: 679px), (max-height: 560px)").matches,
  );
  return (
    <section
      className={a.overview}
      aria-label={tr("기기 작업 현황", "Device activity")}
    >
      <div className={a.controls}>
        <div className={a.title}>
          <strong>{project.name}</strong> / {scope}
        </div>
        <div
          className={a.switches}
          role="group"
          aria-label={tr("조회 기간", "Date range")}
        >
          {periods().map(([id, label]) => (
            <button
              key={id}
              aria-pressed={period === id}
              onClick={() => change(id)}
            >
              {label}
            </button>
          ))}
        </div>
      </div>
      <dl className={a.metrics}>
        {[
          [tr("활동", "Active"), stats.days, tr("일", " d")],
          [
            tr("작업 파일", "Files"),
            stats.unknown && !stats.files ? tr("미상", "Unknown") : stats.files,
            stats.unknown
              ? stats.files
                ? tr("개 이상", "+")
                : ""
              : tr("개", ""),
          ],
          [tr("기기 저장 기록", "Local saves"), stats.saves, tr("건", "")],
          [tr("최초 등록", "First seen"), stats.initial, tr("건", "")],
          [
            tr("파일 내용 변경", "Content changes"),
            stats.modified,
            tr("건", ""),
          ],
          [
            tr("분석으로 확인된 변화", "Verified changes"),
            stats.changes,
            tr("회", ""),
          ],
        ].map(([label, count, unit]) => (
          <div key={label}>
            <dt>{label} </dt>
            <dd>
              {count.toLocaleString(locale())}
              {unit}
            </dd>
          </div>
        ))}
      </dl>
      <div className={a.numbers}>
        <span>
          {project.tracking
            ? tr("추적 중", "Tracking")
            : tr("추적 중지", "Stopped")}{" "}
          · {web}
        </span>
        <details className={a.formats}>
          <summary>
            {tr("형식별 저장", "Saves by format")} {stats.formats.length}
            {tr("종", "")}
            {stats.limitedFiles > 0 &&
              tr(" · 분석 제한 ", " · Limited analysis ") +
                stats.limitedFiles +
                tr("개 파일", " files")}
            {stats.unknown > 0 &&
              tr(" · 분류 미상 ", " · Unclassified ") +
                stats.unknown +
                tr("건", "")}
          </summary>
          <div className={a.breakdown}>
            {stats.formats.map(
              ({ format, saves, modified, changes, limits }) => (
                <div key={format}>
                  <strong>
                    {format.toUpperCase() || tr("미상", "Unknown")}
                  </strong>
                  <span>
                    {tr("저장", "Saves")} {saves}
                    {tr("건 · 파일 변경", " · File changes")} {modified}
                    {tr("건 · 분석으로 확인", " · Verified")} {changes}
                    {tr("회", "")}
                    {limits.length > 0 && " · " + limits.join(" · ")}
                  </span>
                </div>
              ),
            )}
            <p>
              {tr(
                "저장 기록에는 처음 관측한 파일과 내용이 달라진 저장본이 포함됩니다. 연결이 불확실한 저장본은 분류 미상으로 남깁니다. 추적 공백 중 바뀐 파일과 과거 기록, 날짜 미상은 제외합니다.",
                "Saves include newly seen files and files whose contents changed. Uncertain links stay unclassified. Excludes changes during gaps in tracking, imported records and unknown dates.",
              )}
            </p>
            <p>
              {tr(
                "한 저장본에서 여러 항목이 바뀌어도 분석으로 확인된 변화는 한 번입니다. 저장 횟수로 창작 기여도를 판단할 수 없습니다.",
                "Each save counts as one verified change even when several items changed. Save counts cannot measure creative contribution.",
              )}
            </p>
          </div>
        </details>
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => collapse(!collapsed)}
        >
          {tr("날짜", "Date")}{" "}
          {collapsed ? tr("펼치기", "Expand") : tr("접기", "Collapse")}
        </button>
      </div>
      {!collapsed && (
        <>
          <div className={a.chartLabel}>
            <span>
              {period
                ? tr("일별 저장", "Daily saves")
                : tr("최근 7일 저장", "Saves over the last 7 days")}{" "}
              {tr("· 최대", "· Peak")} {peak}
              {tr("건", "")}
            </span>
            <span>
              {cursor.date} ·{" "}
              {cursor.days.length
                ? tr("저장 ", "Saves ") +
                  cursor.saves +
                  tr("건 · 분석으로 확인 ", " · Verified ") +
                  cursor.changes +
                  tr("회", "")
                : tr("기록 없음", "No records")}
            </span>
          </div>
          <div
            className={a.chart}
            data-month={bars.length === 30}
            role="group"
            aria-label={tr(
              "날짜별 저장 기록과 확인된 변화",
              "Daily saves and verified changes",
            )}
            aria-description={tr(
              "좌우 방향키로 날짜를 이동하고 Enter 키로 그날의 기록을 엽니다.",
              "Use the left and right arrows to select a date. Press Enter to open its records.",
            )}
          >
            {bars.map(({ date, saves, changes, days }, i) => {
              const label =
                date +
                tr(" · 저장 ", " · Saves ") +
                saves +
                tr("건 · 분석으로 확인 ", " · Verified ") +
                changes +
                tr("회", "") +
                (!days.length ? tr(" · 기록 없음", " · No records") : "");
              return (
                <button
                  type="button"
                  key={date}
                  title={label}
                  aria-label={label}
                  aria-pressed={date === selected}
                  tabIndex={cursor.date === date ? 0 : -1}
                  onFocus={() => setPoint(date)}
                  onClick={() => change(period, date)}
                  onKeyDown={(e) => {
                    const next = {
                      ArrowLeft: i - 1,
                      ArrowRight: i + 1,
                      Home: 0,
                      End: bars.length - 1,
                    }[e.key];
                    if (next === undefined) return;
                    e.preventDefault();
                    const button =
                      e.currentTarget.parentElement?.children[next];
                    if (button instanceof HTMLElement) button.focus();
                  }}
                >
                  <span className={a.track}>
                    <span
                      style={{
                        height: (peak ? (saves / peak) * 100 : 0) + "%",
                      }}
                    />
                  </span>
                  <span>
                    {bars.length === 30
                      ? date.slice(8)
                      : date.slice(5).replace("-", "/")}
                  </span>
                </button>
              );
            })}
          </div>
        </>
      )}
      {selected && (
        <div className={a.selection}>
          <strong>
            {selected} {tr("활동 내역", "Activity")}
          </strong>
          <button
            onClick={(e) => {
              const section = e.currentTarget.closest("section");
              change(period);
              section
                ?.querySelector<HTMLElement>(
                  "[aria-pressed=true][title], [aria-expanded=false]",
                )
                ?.focus();
            }}
          >
            {tr("기간 전체", "Entire period")}
          </button>
        </div>
      )}
    </section>
  );
}

export function ObservationIcon({
  format,
  kind,
  changed,
}: {
  format?: string;
  kind: Group["kind"];
  changed: boolean;
}) {
  return (
    <span className={a.icon} aria-hidden="true">
      {format ? (
        <span className={a.fileType}>{format.toUpperCase()}</span>
      ) : (
        <Icon
          name={
            kind === "baseline"
              ? "plus"
              : changed
                ? "pencil"
                : kind === "save"
                  ? "doc"
                  : "history"
          }
        />
      )}
    </span>
  );
}

// Mount the native image reader only while a linked row is in view.
export function Thumbnail({
  project,
  scene,
}: {
  project: string;
  scene: number;
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const [visible, show] = useState(false);
  useEffect(() => {
    const observer = new IntersectionObserver(([entry]) =>
      show(entry.isIntersecting),
    );
    observer.observe(ref.current!);
    return () => observer.disconnect();
  }, []);
  return (
    <span ref={ref} className={a.thumbnail} aria-hidden="true">
      {visible && <ImageView id={project} scene={scene} />}
    </span>
  );
}

type Comparison = { current: Row; previous: Row; group: Group };
export function Values({ current, previous, group }: Comparison) {
  const pair = comparedValues(group, current, previous);
  if (!pair) return null;
  return (
    <table
      className={a.values}
      aria-label={tr("기기 저장본 전후 비교", "Compare local versions")}
    >
      <thead>
        <tr>
          <th scope="col">{tr("변경 항목", "Metric")}</th>
          <th scope="col">{tr("변경 전", "Before")}</th>
          <th scope="col">{tr("변경 후", "After")}</th>
        </tr>
      </thead>
      <tbody>
        <tr>
          <th scope="row">{pair.label}</th>
          <td>{pair.before}</td>
          <td>{pair.after}</td>
        </tr>
      </tbody>
    </table>
  );
}
function comparisonText(row: Row) {
  const { characters_added: added, characters_removed: removed } =
    row.record.observation.changes ?? {};
  return added != null && removed != null
    ? formatChange({ added, removed, net: added - removed })
    : summary(row);
}
// Load the two previously approved frames as one pair. A missing or
// unreadable side must never leave the other image labelled as a comparison.
function SavedPictures({
  project,
  before,
  after,
}: {
  project: string;
  before: number;
  after: number;
}) {
  const [shown, show] = useState(after);
  const [loaded, mark] = useState(0);
  const report = useCallback(
    (id: number, bad: boolean) => {
      mark((value) =>
        bad || value === -1 ? -1 : value | (id === before ? 1 : 2),
      );
    },
    [before],
  );
  if (loaded === -1) return null;
  return (
    <div hidden={loaded !== 3} className={a.pictures}>
      <div role="group" aria-label={tr("그림 비교", "Compare pictures")}>
        {[before, after].map((id, index) => (
          <button
            key={id}
            type="button"
            aria-pressed={shown === id}
            onClick={() => show(id)}
          >
            {index === 0 ? tr("이전", "Before") : tr("이후", "After")}
          </button>
        ))}
      </div>
      {[before, after].map((id) => (
        <div key={id} hidden={shown !== id}>
          <ImageView id={project} scene={id} report={report} />
        </div>
      ))}
    </div>
  );
}

export function CompareDialog({
  project,
  scenes,
  current,
  previous,
  group,
  older,
  newer,
  close,
}: {
  older?: () => void;
  newer?: () => void;
  close: () => void;
  project: string;
  scenes: ReadonlyMap<number, { id: number }[]>;
} & Comparison) {
  const ref = useRef<HTMLDialogElement>(null);
  const olderButton = useRef<HTMLButtonElement>(null);
  const newerButton = useRef<HTMLButtonElement>(null);
  const lastStep = useRef<"older" | "newer" | undefined>(undefined);
  useLayoutEffect(() => {
    if (lastStep.current === "older" && !older) newerButton.current?.focus();
    if (lastStep.current === "newer" && !newer) olderButton.current?.focus();
    lastStep.current = undefined;
  }, [current.id, older, newer]);
  const singleFrame = (id: number) => {
    const frames = scenes.get(id);
    return frames?.length === 1 ? frames[0].id : undefined;
  };
  const before = singleFrame(previous.id);
  const after = singleFrame(current.id);
  useLayoutEffect(() => {
    ref.current?.showModal();
  }, []);
  return (
    <dialog
      ref={ref}
      className={s.preview}
      aria-labelledby="local-comparison"
      onClose={close}
    >
      <header>
        <h2 id="local-comparison">
          {tr("기기 저장본 비교", "Compare local saves")}
        </h2>
        <button
          aria-label={tr("닫기", "Close")}
          onClick={() => ref.current?.close()}
        >
          <Icon name="close" />
        </button>
      </header>
      <strong>{current.relative}</strong>
      {(older || newer) && (
        <div className={a.steps}>
          <button
            type="button"
            ref={olderButton}
            aria-label={tr("이전 변경", "Previous change")}
            title={tr("이전 변경", "Previous change")}
            disabled={!older}
            onClick={() => {
              lastStep.current = "older";
              older?.();
            }}
          >
            <Icon name="arrow" />
          </button>
          <span aria-live="polite">
            {group.ids.indexOf(current.id) + 1} / {group.ids.length}
          </span>
          <button
            type="button"
            ref={newerButton}
            aria-label={tr("다음 변경", "Next change")}
            title={tr("다음 변경", "Next change")}
            disabled={!newer}
            onClick={() => {
              lastStep.current = "newer";
              newer?.();
            }}
          >
            <Icon name="arrow" />
          </button>
        </div>
      )}
      <div className={a.comparison}>
        {[previous, current].map((row, index) => (
          <div className={s.sample} key={row.id}>
            <strong>
              {index ? tr("선택", "Select") : tr("비교 기준", "Baseline")}{" "}
              {tr("· 기록", "· Record")} {row.id}
            </strong>
            <span>
              {row.record.observation.source === "rescan"
                ? tr("재검사", "Rescan")
                : tr("관측", "Observed")}{" "}
              ·{" "}
              {displayDate(rowTime(row.record)?.replace("T", " ")) ??
                tr("시각 미상", "Unknown time")}
            </span>
            {row.relative !== current.relative && <span>{row.relative}</span>}
          </div>
        ))}
      </div>
      {before !== undefined && after !== undefined && before !== after && (
        <SavedPictures
          key={JSON.stringify([
            project,
            previous.id,
            current.id,
            before,
            after,
          ])}
          project={project}
          before={before}
          after={after}
        />
      )}
      <Values current={current} previous={previous} group={group} />
      <strong>{comparisonText(current)}</strong>
      {previous.id === current.detail_v2?.basis && (
        <RegionMap
          key={JSON.stringify([
            project,
            current.id,
            current.detail_v2.revision,
          ])}
          project={project}
          row={current}
        />
      )}
      {localDetailText(current) && (
        <span>
          {tr("기기 전용 ·", "Local only ·")} {localDetailText(current)}
        </span>
      )}
      <p className={s.notice}>
        {tr(
          "이 기기에서 비교한 두 저장본입니다.",
          "These versions were compared on this device.",
        )}{" "}
        {group.rule}
      </p>
      <button className={s.secondary} onClick={() => ref.current?.close()}>
        {tr("활동 내역으로", "Back to activity")}
      </button>
    </dialog>
  );
}

function RegionMap({ project, row }: { project: string; row: Row }) {
  const detail = row.detail_v2;
  const revision = detail?.revision;
  const basisId = detail?.basis;
  const enabled = detail?.regions && basisId === row.previous && !!basisId;
  const [grid, set] = useState<RegionGrid>();
  useEffect(() => {
    set(undefined);
    if (!enabled) return;
    let active = true;
    void invoke<RegionGrid>("comparison_regions", {
      projectId: project,
      rowId: row.id,
      basisId,
      revision,
    })
      .then((g) => {
        if (active) set(g);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [project, row.id, enabled, basisId, revision]);
  if (!enabled || !grid || !detail) return null;
  const label = regionLabel(
    grid,
    detail.facts.tiles_total,
    detail.facts.tiles_changed,
  );
  if (!label) return null;
  const { columns, rows, changed } = grid;
  return (
    <svg
      role="img"
      aria-label={label}
      className={a.regionMap}
      viewBox={`0 0 ${columns} ${rows}`}
    >
      <defs>
        <pattern
          id="region-lines"
          width="1"
          height="1"
          patternUnits="userSpaceOnUse"
        >
          <path
            d="M1 0H0V1"
            fill="none"
            stroke="currentColor"
            strokeWidth=".035"
            opacity=".45"
          />
        </pattern>
        <pattern
          id="region-mark"
          width=".2"
          height=".2"
          patternUnits="userSpaceOnUse"
        >
          <rect width=".2" height=".2" fill="currentColor" opacity=".35" />
          <path d="M0 .2L.2 0" stroke="currentColor" strokeWidth=".04" />
        </pattern>
      </defs>
      <rect width={columns} height={rows} fill="url(#region-lines)" />
      <path
        fill="url(#region-mark)"
        d={changed
          .map(
            (i) =>
              "M" + (i % columns) + " " + Math.floor(i / columns) + "h1v1h-1Z",
          )
          .join("")}
      />
    </svg>
  );
}
