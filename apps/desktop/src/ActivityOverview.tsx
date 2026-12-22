import { t as localize, displayDate, locale } from "./i18n.js";
import { invoke } from "@tauri-apps/api/core";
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
      aria-label={localize("activityOverview.deviceActivity")}
    >
      <div className={a.controls}>
        <div className={a.title}>
          <strong>{project.name}</strong> / {scope}
        </div>
        <div
          className={a.switches}
          role="group"
          aria-label={localize("activityOverview.dateRange")}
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
          [
            localize("activityOverview.active"),
            stats.days,
            localize("activityOverview.d"),
          ],
          [
            localize("activityOverview.files"),
            stats.unknown && !stats.files
              ? localize("activityOverview.unknown")
              : stats.files,
            stats.unknown
              ? stats.files
                ? localize("affix.atLeastItems")
                : ""
              : localize("affix.items"),
          ],
          [
            localize("activityOverview.localSaves"),
            stats.saves,
            localize("affix.records"),
          ],
          [
            localize("activityOverview.firstSeen"),
            stats.initial,
            localize("affix.records"),
          ],
          [
            localize("activityOverview.contentChanges"),
            stats.modified,
            localize("affix.records"),
          ],
          [
            localize("activityOverview.verifiedChanges"),
            stats.changes,
            localize("affix.times"),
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
            ? localize("activityOverview.tracking")
            : localize("activityOverview.stopped")}{" "}
          · {web}
        </span>
        <details className={a.formats}>
          <summary>
            {localize("activityOverview.savesByFormat")} {stats.formats.length}
            {localize("affix.kinds")}
            {stats.limitedFiles > 0 &&
              localize("activityOverview.limitedAnalysis") +
                stats.limitedFiles +
                localize("activityOverview.files2")}
            {stats.unknown > 0 &&
              localize("activityOverview.unclassified") +
                stats.unknown +
                localize("affix.records")}
          </summary>
          <div className={a.breakdown}>
            {stats.formats.map(
              ({ format, saves, modified, changes, limits }) => (
                <div key={format}>
                  <strong>
                    {format.toUpperCase() ||
                      localize("activityOverview.unknown")}
                  </strong>
                  <span>
                    {localize("activityOverview.saves")} {saves}
                    {localize("activityOverview.fileChanges")} {modified}
                    {localize("activityOverview.verified")} {changes}
                    {localize("affix.times")}
                    {limits.length > 0 && " · " + limits.join(" · ")}
                  </span>
                </div>
              ),
            )}
            <p>
              {localize("activityOverview.savesIncludeNewlySeenFilesAndFiles")}
            </p>
            <p>
              {localize("activityOverview.eachSaveCountsAsOneVerifiedChange")}
            </p>
          </div>
        </details>
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => collapse(!collapsed)}
        >
          {localize("activityOverview.date")}{" "}
          {collapsed
            ? localize("activityOverview.expand")
            : localize("activityOverview.collapse")}
        </button>
      </div>
      {!collapsed && (
        <>
          <div className={a.chartLabel}>
            <span>
              {period
                ? localize("activityOverview.dailySaves")
                : localize("activityOverview.savesOverTheLast7Days")}{" "}
              {localize("activityOverview.peak")} {peak}
              {localize("affix.records")}
            </span>
            <span>
              {cursor.date} ·{" "}
              {cursor.days.length
                ? localize("activityOverview.saves2") +
                  cursor.saves +
                  localize("activityOverview.verified2") +
                  cursor.changes +
                  localize("affix.times")
                : localize("activityOverview.noRecords")}
            </span>
          </div>
          <div
            className={a.chart}
            data-month={bars.length === 30}
            role="group"
            aria-label={localize(
              "activityOverview.dailySavesAndVerifiedChanges",
            )}
            aria-description={localize(
              "activityOverview.useTheLeftAndRightArrowsTo",
            )}
          >
            {bars.map(({ date, saves, changes, days }, i) => {
              const label =
                date +
                localize("activityOverview.saves3") +
                saves +
                localize("activityOverview.verified2") +
                changes +
                localize("affix.times") +
                (!days.length ? localize("activityOverview.noRecords2") : "");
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
            {selected} {localize("activityOverview.activity")}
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
            {localize("activityOverview.entirePeriod")}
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
      aria-label={localize("activityOverview.compareLocalVersions")}
    >
      <thead>
        <tr>
          <th scope="col">{localize("activityOverview.metric")}</th>
          <th scope="col">{localize("activityOverview.before")}</th>
          <th scope="col">{localize("activityOverview.after")}</th>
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
      <div
        role="group"
        aria-label={localize("activityOverview.comparePictures")}
      >
        {[before, after].map((id, index) => (
          <button
            key={id}
            type="button"
            aria-pressed={shown === id}
            onClick={() => show(id)}
          >
            {index === 0
              ? localize("activityOverview.before2")
              : localize("activityOverview.after2")}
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
          {localize("activityOverview.compareLocalSaves")}
        </h2>
        <button
          aria-label={localize("activityOverview.close")}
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
            aria-label={localize("activityOverview.previousChange")}
            title={localize("activityOverview.previousChange")}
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
            aria-label={localize("activityOverview.nextChange")}
            title={localize("activityOverview.nextChange")}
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
              {index
                ? localize("activityOverview.select")
                : localize("activityOverview.baseline")}{" "}
              {localize("activityOverview.record")} {row.id}
            </strong>
            <span>
              {row.record.observation.source === "rescan"
                ? localize("activityOverview.rescan")
                : localize("activityOverview.observed")}{" "}
              ·{" "}
              {displayDate(rowTime(row.record)?.replace("T", " ")) ??
                localize("activityOverview.unknownTime")}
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
          {localize("activityOverview.localOnly")} {localDetailText(current)}
        </span>
      )}
      <p className={s.notice}>
        {localize("activityOverview.theseVersionsWereComparedOnThisDevice")}{" "}
        {group.rule}
      </p>
      <button className={s.secondary} onClick={() => ref.current?.close()}>
        {localize("activityOverview.backToActivity")}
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
