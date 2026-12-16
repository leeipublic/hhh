import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Icon } from "./Icons";
import { type Project, type Row, summary } from "./log";
import {
  formatChange,
  localDetailText,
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
    <section className={a.overview} aria-label="기기 작업 현황">
      <div className={a.controls}>
        <div className={a.title}>
          <strong>{project.name}</strong> / {scope}
        </div>
        <div className={a.switches} role="group" aria-label="조회 기간">
          {periods.map(([id, label]) => (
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
          ["활동", stats.days, "일"],
          [
            "작업 파일",
            stats.unknown && !stats.files ? "미상" : stats.files,
            stats.unknown ? (stats.files ? "개 이상" : "") : "개",
          ],
          ["기기 저장 기록", stats.saves, "건"],
          ["최초 등록", stats.initial, "건"],
          ["파일 내용 변경", stats.modified, "건"],
          ["분석으로 확인된 변화", stats.changes, "회"],
        ].map(([label, count, unit]) => (
          <div key={label}>
            <dt>{label} </dt>
            <dd>
              {count.toLocaleString("ko-KR")}
              {unit}
            </dd>
          </div>
        ))}
      </dl>
      <div className={a.numbers}>
        <span>
          {project.tracking ? "추적 중" : "추적 중지"} · {web}
        </span>
        <details className={a.formats}>
          <summary>
            형식별 저장 {stats.formats.length}종
            {stats.limitedFiles > 0 &&
              " · 분석 제한 " + stats.limitedFiles + "개 파일"}
            {stats.unknown > 0 && " · 분류 미상 " + stats.unknown + "건"}
          </summary>
          <div className={a.breakdown}>
            {stats.formats.map(
              ({ format, saves, modified, changes, limits }) => (
                <div key={format}>
                  <strong>{format.toUpperCase() || "미상"}</strong>
                  <span>
                    저장 {saves}건 · 파일 변경 {modified}건 · 분석으로 확인{" "}
                    {changes}회{limits.length > 0 && " · " + limits.join(" · ")}
                  </span>
                </div>
              ),
            )}
            <p>
              저장 기록에는 처음 관측한 파일과 내용이 달라진 저장본이
              포함됩니다. 연결이 불확실한 저장본은 분류 미상으로 남깁니다. 추적
              공백 중 바뀐 파일과 과거 기록, 날짜 미상은 제외합니다.
            </p>
            <p>
              한 저장본에서 여러 항목이 바뀌어도 분석으로 확인된 변화는 한
              번입니다. 저장 횟수로 창작 기여도를 판단할 수 없습니다.
            </p>
          </div>
        </details>
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => collapse(!collapsed)}
        >
          날짜 {collapsed ? "펼치기" : "접기"}
        </button>
      </div>
      {!collapsed && (
        <>
          <div className={a.chartLabel}>
            <span>
              {period ? "일별 저장" : "최근 7일 저장"} · 최대 {peak}건
            </span>
            <span>
              {cursor.date} ·{" "}
              {cursor.days.length
                ? "저장 " +
                  cursor.saves +
                  "건 · 분석으로 확인 " +
                  cursor.changes +
                  "회"
                : "기록 없음"}
            </span>
          </div>
          <div
            className={a.chart}
            data-month={bars.length === 30}
            role="group"
            aria-label="날짜별 저장 기록과 확인된 변화"
            aria-description="좌우 방향키로 날짜를 이동하고 Enter 키로 그날의 기록을 엽니다."
          >
            {bars.map(({ date, saves, changes, days }, i) => {
              const label =
                date +
                " · 저장 " +
                saves +
                "건 · 분석으로 확인 " +
                changes +
                "회" +
                (!days.length ? " · 기록 없음" : "");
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
          <strong>{selected} 활동 내역</strong>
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
            기간 전체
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
    <table className={a.values} aria-label="기기 저장본 전후 비교">
      <thead>
        <tr>
          <th scope="col">변경 항목</th>
          <th scope="col">변경 전</th>
          <th scope="col">변경 후</th>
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
export function CompareDialog({
  project,
  scenes,
  current,
  previous,
  group,
  close,
}: {
  close: () => void;
  project: string;
  scenes: ReadonlyMap<number, { id: number }[]>;
} & Comparison) {
  const ref = useRef<HTMLDialogElement>(null);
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
        <h2 id="local-comparison">기기 저장본 비교</h2>
        <button aria-label="닫기" onClick={() => ref.current?.close()}>
          <Icon name="close" />
        </button>
      </header>
      <strong>{current.relative}</strong>
      <div className={a.comparison}>
        {[previous, current].map((row, index) => (
          <div className={s.sample} key={row.id}>
            <strong>
              {index ? "선택" : "비교 기준"} · 기록 {row.id}
            </strong>
            <span>
              {row.record.observation.source === "rescan" ? "재검사" : "관측"} ·{" "}
              {rowTime(row.record)?.replace("T", " ") ?? "시각 미상"}
            </span>
            {row.relative !== current.relative && <span>{row.relative}</span>}
            {scenes.get(row.id)?.map((frame) => (
              <ImageView key={frame.id} id={project} scene={frame.id} />
            ))}
          </div>
        ))}
      </div>
      <Values current={current} previous={previous} group={group} />
      <strong>{comparisonText(current)}</strong>
      {localDetailText(current) && (
        <span>기기 전용 · {localDetailText(current)}</span>
      )}
      <p className={s.notice}>
        이 기기에서 비교한 두 저장본입니다. {group.rule}
      </p>
      <button className={s.secondary} onClick={() => ref.current?.close()}>
        활동 내역으로
      </button>
    </dialog>
  );
}
