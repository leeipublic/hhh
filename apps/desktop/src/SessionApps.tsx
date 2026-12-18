import { tr, locale } from "./i18n.js";
import { AppTile, Help } from "./RunningApps";
import { Icon } from "./Icons";
import type { Live, Snapshot } from "./log";
import hhhLogo from "../src-tauri/icons/icon.png";
import { useState, useEffect, useRef, useId } from "react";
import { invoke } from "@tauri-apps/api/core";
import s from "./work.module.css";
import { useText } from "./slots";
type Span = [number, number];
export type Item = {
  count?: number;
  legacy?: boolean;
  top?: { name: string; iconKey?: string | null }[];
  reason?: string;
  startedAt?: number;
  interrupted?: boolean;
  id: string;
  end: number;
  links: Record<string, number>;
};
type Payload = {
  observedUntilMs: number;
  scope: string;
  catalogRevision: number;
  endKnown: boolean;
  apps: {
    id: number;
    name: string;
    product: string | null;
    category: string;
    durationUnknown?: true;
    running: Span[];
    foreground: Span[];
  }[];
  gaps: {
    fromMs: number;
    toMs: number | null;
    reason: string;
    channel: string;
  }[];
};
export type Preview = {
  startedAt?: number;
  active?: Record<number, number>;

  icons?: Record<number, string | null>;
  payload: Payload;
};
export const labels: () => Record<string, string> = () => ({
  ai_native: tr("AI 중심", "AI-focused"),
  ai_infrastructure: tr("AI 실행 환경", "AI runtime"),
  ai_integrated: tr("AI 기능 포함", "Includes AI"),
  general: tr("범용", "General"),
  unknown: tr("미분류", "Unclassified"),
  locked: tr("잠금", "Locked"),
  sleep: tr("절전", "Sleep"),
  session: tr("사용자 전환", "User switch"),
  permission: tr("권한 변경", "Permission changed"),
  lost: tr("신호 누락", "Signal lost"),
  stopped: tr("기록 중단", "Recording stopped"),
  crash: tr("비정상 종료", "Unexpected exit"),
});
export function seconds(v: number | null) {
  if (v === null) return tr("확인 불가", "Unknown");
  if (v > 0 && v < 1000) return tr("1초 미만", "Under 1 s");
  const n = Math.floor(v / 1000);
  return [
    n >= 3600 ? Math.floor(n / 3600) + tr("시간", " hr") : "",
    n >= 60 ? (Math.floor(n / 60) % 60) + tr("분", " min") : "",
    (n % 60) + tr("초", " s"),
  ]
    .filter(Boolean)
    .join(" ");
}
export const stamp = (v: number) =>
  new Date(v).toLocaleTimeString(locale(), {
    hour12: false,
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
export function LiveTable({ live, stale }: { live: Live; stale: boolean }) {
  const front = live.apps?.find((app) => app.front);
  const event = live.event?.[1];
  const uncertain =
    stale || live.reason != null || live.age === null || live.age > 3000;
  return (
    <div>
      <div className="spread">
        <b>
          {live.stopped
            ? tr("앱 기록 중단 · ", "App recording stopped · ") +
              stamp(live.startedAt + live.end)
            : uncertain
              ? tr("확인 필요 · ", "Check needed · ") +
                (labels()[live.reason ?? ""] ??
                  tr("연결 지연", "Connection delayed"))
              : tr("지금 맨 앞에 있는 앱 · ", "Foreground app · ") +
                (front?.name ?? tr("확인 불가", "Unknown"))}
        </b>
        <small>
          {tr("최근 확인", "Last check")}{" "}
          {live.lastGood === null
            ? tr("대기 중", "Waiting")
            : stamp(live.startedAt + live.lastGood)}
        </small>
      </div>
      {uncertain && !live.stopped && (
        <p className="warn">
          {tr(
            "마지막 확인 이후의 앱 상태는 알 수 없어요.",
            "App status unknown since the last check.",
          )}
        </p>
      )}
      {live.apps ? (
        <>
          <div className="grid muted">
            <b>{tr("앱 이름", "App name")}</b>
            <b>{tr("합계 실행 시간", "Total runtime")}</b>
            <b>
              {live.apps.some((a) => a.active != null)
                ? tr("활성 조작 시간 (추정)", "Interaction (est.)")
                : tr("맨 앞에 있던 시간", "Foreground time")}
            </b>
          </div>
          {live.apps.map((app) => (
            <div className="grid" key={app.id}>
              <div className="appname">
                <AppTile name={app.name} iconKey={app.iconKey} />
                {app.name}
                {!app.open &&
                  !live.stopped &&
                  !uncertain &&
                  tr(" · 닫힘", " · Closed")}
              </div>
              {[
                app.running,
                live.apps?.some((a) => a.active != null)
                  ? (app.active ?? null)
                  : app.foreground,
              ].map((v, i) => (
                <div key={i}>
                  {seconds(v)}
                  <div className="meter" aria-hidden="true">
                    {v !== null && (
                      <i
                        style={{
                          width:
                            Math.min(100, (v * 100) / Math.max(1, live.end)) +
                            "%",
                        }}
                      />
                    )}
                  </div>
                </div>
              ))}
            </div>
          ))}
          <div className="helpLine">
            <small>{tr("시간 계산 방법", "How time is calculated")}</small>
            <Help label={tr("시간 계산", "Timing")}>
              {tr(
                "여러 앱의 실행 시간은 겹칠 수 있어요. 활성 조작 시간은 앱이 맨 앞에 있고 최근 5초 안에 입력이 감지된 구간의 추정치예요. 확인할 수 없는 경우 전면 시간만 표시해요.",
                "App runtimes can overlap. Interaction time estimates when an app was in front and input was detected within the last five seconds. When unavailable, only foreground time is shown.",
              )}
            </Help>
          </div>
        </>
      ) : (
        <p>{tr("앱별 시간을 확인하고 있어요.", "Checking app times.")}</p>
      )}
      {live.stopped ? (
        <p>
          {tr(
            "앱 기록 중단 이후는 확인하지 않아요.",
            "No checks after app recording stops.",
          )}
        </p>
      ) : (
        !uncertain &&
        event && (
          <p className="muted">
            {tr("최근 변화 ·", "Latest ·")}{" "}
            {event === "start"
              ? tr("앱 기록을 시작했어요.", "App recording started.")
              : event === "resume"
                ? tr("앱 기록을 다시 확인했어요.", "App records rechecked.")
                : event === "focus" && front
                  ? front.name +
                    tr("이 맨 앞으로 왔어요.", " moved to the front.")
                  : tr("열려 있는 앱이 바뀌었어요.", "Open apps changed.")}
          </p>
        )
      )}
      {!!live.gapCount && (
        <details>
          <summary>
            {tr("확인하지 못한 구간", "Unknown intervals")} {live.gapCount}
            {tr("개 · 최근 10개 보기", " · Show last 10")}
          </summary>
          {live.gaps?.map((g, i) => (
            <p key={i}>
              {labels()[g.reason]} ·{" "}
              {g.channel === "foreground"
                ? tr("맨 앞 앱", "Foreground app")
                : tr("전체", "All")}{" "}
              · {stamp(live.startedAt + g.fromMs)} –{" "}
              {g.toMs === null
                ? tr("종료 미상", "End unknown")
                : stamp(live.startedAt + g.toMs)}
            </p>
          ))}
        </details>
      )}
    </div>
  );
}
export const total = (list: Span[]) =>
  seconds(list.reduce((sum, [a, b]) => sum + b - a, 0));
export function spans(list: Span[]) {
  return list.map(([a, b]) => seconds(a) + "–" + seconds(b)).join(", ");
}
const palette = ["#308368", "#667bc5", "#ce8842", "#ae6d9e", "#2d8ea6"];
function dayOf(start?: number) {
  if (start == null) return tr("날짜 미상", "Unknown date");
  const d = new Date(start),
    now = new Date();
  if (d.toDateString() === now.toDateString()) return tr("오늘", "Today");
  now.setDate(now.getDate() - 1);
  if (d.toDateString() === now.toDateString()) return tr("어제", "Yesterday");
  return d.toLocaleDateString(locale());
}
function interval(x: Item, index: number) {
  if (x.startedAt == null) return tr("기록 ", "Record ") + index;
  const start = new Date(x.startedAt),
    end = new Date(x.startedAt + x.end);
  const hm = (d: Date) =>
    String(d.getHours()).padStart(2, "0") +
    ":" +
    String(d.getMinutes()).padStart(2, "0");
  const label = (d: Date) =>
    x.end < 60000
      ? hm(d) + ":" + String(d.getSeconds()).padStart(2, "0")
      : hm(d);
  const date =
    end.toDateString() === start.toDateString()
      ? ""
      : end.toLocaleDateString(locale()) + " ";
  return (
    label(start) +
    " – " +
    (x.interrupted ? tr("종료 미상", "End unknown") : date + label(end))
  );
}
const sumMs = (spans: Span[]) => spans.reduce((sum, [a, b]) => sum + b - a, 0);
// Decoration for pre-icon records only. Never join observations or grants by name.
function HistoryIcon({
  name,
  iconKey,
  legacy,
}: {
  name: string;
  iconKey?: string | null;
  legacy?: Snapshot["apps"];
}) {
  if (iconKey || !legacy) return <AppTile name={name} iconKey={iconKey} />;
  const candidates = legacy.filter(
    (app) => typeof app !== "string" && app.name === name,
  );
  if (name === "hhh" && !candidates.length)
    return (
      <span className="tile" aria-hidden="true">
        <img alt="" src={hhhLogo} />
      </span>
    );
  const match = candidates.length === 1 ? candidates[0] : undefined;
  return (
    <AppTile
      name={name}
      iconKey={match && typeof match !== "string" ? match.iconKey : null}
    />
  );
}
export function Breakdown({
  view,
  item,
  legacy,
}: {
  view: Preview;
  item: Item;
  legacy?: Snapshot["apps"];
}) {
  const [focus, selectSpan] = useState<string>();
  const { apps, gaps, scope, catalogRevision } = view.payload;
  const sorted = [...apps].sort(
    (a, b) => sumMs(b.foreground) - sumMs(a.foreground),
  );
  const time = (ms: number) =>
    item.startedAt != null ? stamp(item.startedAt + ms) : seconds(ms);
  const width = (ms: number) =>
    Math.min(100, (100 * ms) / Math.max(1, item.end)) + "%";
  const parts = sorted
    .flatMap((app, i) =>
      app.foreground.map(([from, to]) => ({
        from,
        to,
        name: app.name,
        color: palette[i % palette.length],
      })),
    )
    .sort((a, b) => a.from - b.from);
  return (
    <>
      <b>{tr("맨 앞에 있던 앱 순서", "Foreground app sequence")}</b>
      {item.end > 0 && (
        <div
          className="track spanRail"
          aria-label={tr("앱별 전면 구간", "Foreground periods by app")}
        >
          {parts.map(({ from, to, name, color }, i) => (
            <button
              key={i}
              aria-label={name + " " + time(from) + " – " + time(to)}
              onClick={() =>
                selectSpan(name + " · " + time(from) + " – " + time(to))
              }
              title={name + " · " + time(from) + " – " + time(to)}
              style={{
                left: width(from),
                width: width(to - from),
                background: color,
              }}
            />
          ))}
          {gaps.map(({ fromMs, toMs }, i) => (
            <i
              className="gap"
              key={i}
              style={{
                left: width(fromMs),
                width: width((toMs ?? item.end) - fromMs),
              }}
            />
          ))}
        </div>
      )}
      {focus && <small role="status">{focus}</small>}
      {!parts.length && (
        <p>
          {tr(
            "맨 앞에 있던 시간이 확인되지 않았어요.",
            "No foreground time detected.",
          )}
        </p>
      )}
      {gaps.length > 0 && (
        <small>
          <i className="gap gapKey" />
          {tr("사선 ·", "Hatching ·")}{" "}
          {gaps.length === 1
            ? (labels()[gaps[0].reason] ?? tr("확인 불가", "Unknown")) +
              " " +
              (gaps[0].toMs === null
                ? tr("종료 미상", "End unknown")
                : seconds(gaps[0].toMs - gaps[0].fromMs))
            : tr("확인하지 못한 구간 ", "Unknown periods ") +
              gaps.length +
              tr("개", "")}
        </small>
      )}
      {sorted.map((app, i) => {
        const front =
          app.durationUnknown ||
          (!app.foreground.length &&
            gaps.some(
              (g) =>
                g.channel === "foreground" &&
                app.running.some(
                  ([a, b]) => a < (g.toMs ?? Infinity) && b > g.fromMs,
                ),
            ))
            ? null
            : sumMs(app.foreground);
        return (
          <div className="rank" key={app.id}>
            <HistoryIcon
              name={app.name}
              iconKey={view.icons?.[app.id]}
              legacy={legacy}
            />
            <b title={app.name}>{app.name}</b>
            <strong>
              {view.active
                ? tr("활성 조작 시간 (추정)", "Interaction (est.)")
                : view.startedAt
                  ? tr("전면 시간", "In front")
                  : tr("앞에", "Foreground")}{" "}
              <span>
                {seconds(view.active ? (view.active[app.id] ?? null) : front)}
              </span>
            </strong>
            <span className="track">
              {front !== null && (
                <i
                  style={{
                    width: width(
                      view.active ? (view.active[app.id] ?? 0) : front,
                    ),
                    background: palette[i % palette.length],
                  }}
                />
              )}
            </span>
            <small>
              {tr("합계 실행 시간", "Total runtime")}{" "}
              {app.durationUnknown
                ? tr("확인 불가", "Unknown")
                : total(app.running)}
            </small>
          </div>
        );
      })}
      {!apps.length && <p>{tr("확인한 앱이 없어요.", "No apps detected.")}</p>}
      <details>
        <summary>{tr("시간대별로 보기", "View by time")}</summary>
        <p>
          {tr(
            "여러 앱이 함께 열릴 수 있어요. 맨 앞에 있었던 시간은 실제 작업 시간과 다를 수 있어요.",
            "Apps can be open at the same time. Foreground time may differ from actual work time.",
          )}
        </p>
        {parts.map(({ from, to, name, color }, i) => (
          <div key={i} className="segment">
            <i style={{ background: color }} />
            {name}
            <time>
              {time(from)} – {time(to)}
            </time>
          </div>
        ))}
        {gaps.map((g, i) => (
          <p key={i}>
            {labels()[g.reason] ?? tr("확인 불가", "Unknown")} ·{" "}
            {g.channel === "foreground"
              ? tr("맨 앞 앱", "Foreground app")
              : tr("전체", "All")}{" "}
            · {time(g.fromMs)} –{" "}
            {g.toMs === null ? tr("종료 미상", "End unknown") : time(g.toMs)}
          </p>
        ))}
        {Object.entries(item.links).map(([id, at]) => (
          <p key={id}>
            {tr("파일 기록", "File records")} {id} · {time(at)}
          </p>
        ))}
      </details>
      <details>
        <summary>
          {tr("앱 분류와 측정 범위", "App categories and scope")}
        </summary>
        {legacy && (
          <p>
            {tr(
              "이전 버전의 기록이에요. 지금 같은 이름으로 실행 중인 앱이 하나일 때 그 아이콘을 표시해요. 당시 앱과 다를 수 있어요.",
              "Earlier record. When just one running app has this name, its icon is shown. It may be a different app.",
            )}
          </p>
        )}
        <p>
          {tr(
            "일반 앱 창을 확인해요. 브라우저 탭이나 숨겨진 앱은 빠질 수 있어요. 시간은 작업 시작 기준이에요.",
            "Checks ordinary app windows. Browser tabs or hidden apps may be missing. Times are relative to the start of work.",
          )}
        </p>
        {apps.map((a) => (
          <p key={a.id}>
            {a.name} ·{" "}
            <strong>
              {labels()[a.category] ?? tr("미분류", "Unclassified")}
            </strong>
            <br />
            {tr("열림 ·", "Open ·")}{" "}
            {spans(a.running) || tr("확인 불가", "Unknown")}
          </p>
        ))}
        <small>
          {scope} {tr("· 분류 목록 v", "· Category list v")}
          {catalogRevision}
        </small>
      </details>
    </>
  );
}
export function SessionApps({
  project,
  running,
  row,
  live,
  tracking,
  stale,
  expanded,
  onExpand,
}: {
  project: string;
  running?: Snapshot["apps"];
  row?: number;
  live?: Live;
  tracking?: boolean;
  stale?: boolean;
  expanded?: boolean;
  onExpand?: (value: boolean) => void;
}) {
  const wording = useText();
  const [items, list] = useState<Item[]>(),
    [selected, pick] = useState<Item>(),
    [view, set] = useState<Preview>(),
    [error, fail] = useState(false),
    [busy, wait] = useState(false);
  const [confirmErase, askErase] = useState(false),
    [eraseError, eraseFailed] = useState(false);
  const p = view?.payload;
  const [more, hasMore] = useState(false);
  async function load(item?: Item, before = "") {
    wait(true);
    fail(false);
    if (!before) {
      set(undefined);
      pick(item);
    }
    askErase(false);
    eraseFailed(false);
    try {
      if (item) {
        const preview = await invoke<Preview>("preview_session_apps", {
          project,
          row,
          sessionId: item.id,
        });
        set(preview);
      } else {
        const batch =
          (await invoke<Item[]>("list_app_sessions", {
            project,
            row,
            before,
          })) ?? [];
        hasMore(batch.length === 12);
        list(before ? [...(items ?? []), ...batch] : batch);
      }
    } catch {
      fail(true);
    } finally {
      wait(false);
    }
  }
  const sorted = items
    ?.slice()
    .sort((a, b) => (b.startedAt ?? -1) - (a.startedAt ?? -1));
  const [internal, toggle] = useState(false);
  const open = expanded ?? internal;
  const panel = useId();
  const wasTracking = useRef(tracking);
  useEffect(() => {
    const ended = wasTracking.current && !tracking;
    wasTracking.current = tracking;
    if (!open && ended) list(undefined);
    if (open && (!items || ended)) void load();
  }, [open, tracking]);
  return (
    <section className="box">
      <button
        className="fold"
        disabled={busy}
        aria-expanded={open}
        aria-controls={panel}
        onClick={() => {
          if (open) {
            list(undefined);
            set(undefined);
            fail(false);
          }
          if (onExpand) onExpand(!open);
          else toggle(!open);
        }}
      >
        <>
          <span>
            <Icon name={open ? "down" : "arrow"} />
            {tr("작업 중 열려 있던 앱", "Apps open during work")}
          </span>
          <span className="hint">
            {stale
              ? tr("확인 필요", "Check needed")
              : live?.stopped
                ? tr("앱 기록 중단", "App recording stopped")
                : live
                  ? tr("이번 작업 ", "This session ") +
                    live.count +
                    tr("개", "")
                  : tracking
                    ? tr("이번 작업 꺼짐", "Off this session")
                    : tr("지난 기록", "Past records")}{" "}
            · {open ? tr("접기", "Collapse") : tr("펼치기", "Expand")}
          </span>
        </>
      </button>
      <div id={panel} className="detail" hidden={!open}>
        {live ? (
          <LiveTable live={live} stale={!!stale} />
        ) : (
          <p>
            {tracking
              ? tr(
                  "이 작업에서는 앱을 기록하지 않아요.",
                  "App recording is off for this session.",
                )
              : tr(
                  "작업을 시작하면 여기에 앱 기록이 표시돼요.",
                  "App records appear here when you start work.",
                )}
          </p>
        )}
        {error && (
          <p role="alert">
            {tr(
              "지난 앱 기록을 열 수 없어요.",
              "Could not open past app records.",
            )}{" "}
            <button onClick={() => load()}>
              {tr("다시 불러오기", "Reload")}
            </button>
          </p>
        )}
        <section className="recap">
          <h3>
            {tr("지난 앱 기록", "Past app records")}
            {items
              ? " · " +
                items.length +
                tr("건", "") +
                (more ? tr(" 이상", "+") : "")
              : ""}
          </h3>
          {busy && !selected && (
            <p role="status">
              {tr("기록을 불러오고 있어요…", "Loading records…")}
            </p>
          )}
          {items?.length === 0 && (
            <p className="muted">
              {tr(
                "아직 끝난 앱 기록이 없어요.",
                "No completed app records yet.",
              )}
            </p>
          )}
          {sorted?.map((x, i) => {
            const openRow = selected === x;
            const date = dayOf(x.startedAt);
            return (
              <div key={x.id}>
                {(!i || date !== dayOf(sorted[i - 1].startedAt)) && (
                  <h4>{date}</h4>
                )}
                <div className="moment">
                  <button
                    className="sessionLine"
                    title={x.top?.map((a) => a.name).join(", ")}
                    aria-expanded={openRow}
                    aria-disabled={busy}
                    onClick={() => {
                      if (busy) return;
                      if (openRow) {
                        pick(undefined);
                        set(undefined);
                        fail(false);
                      } else void load(x);
                    }}
                  >
                    <span className="stack" aria-hidden="true">
                      {x.top?.length ? (
                        x.top.map((app, i) => (
                          <HistoryIcon
                            key={i}
                            {...app}
                            legacy={x.legacy ? running : undefined}
                          />
                        ))
                      ) : (
                        <Icon name="history" />
                      )}
                      {(x.count ?? 0) > 3 && <small>+{x.count! - 3}</small>}
                    </span>
                    <span className="slot">
                      <b>{interval(x, sorted.length - i)}</b>
                      <small>
                        {x.count != null
                          ? tr("앱 ", "Apps ") + x.count + tr("개", "")
                          : tr("앱 보기", "View apps")}
                        {x.legacy &&
                          !!x.top?.length &&
                          " · " + x.top.map((app) => app.name).join(", ")}
                        {x.reason
                          ? " · " +
                            (labels()[x.reason] ?? tr("확인 불가", "Unknown"))
                          : ""}
                      </small>
                    </span>
                    <span className="duration">{seconds(x.end)}</span>
                    <Icon name={openRow ? "down" : "arrow"} />
                  </button>
                  {openRow &&
                    selected &&
                    (view ? (
                      <div className="breakdown">
                        <Breakdown
                          item={selected}
                          view={view}
                          legacy={x.legacy ? running : undefined}
                        />
                        {confirmErase ? (
                          <div>
                            <p>
                              {wording(
                                "sessionApps.delete",
                                "이 기기에서 해당 세션의 앱 기록을 삭제합니다.",
                                "Remove this session’s app records from this device.",
                              )}
                            </p>
                            {eraseError && (
                              <p role="alert">
                                {wording(
                                  "sessionApps.deleteFailed",
                                  "삭제하지 못했습니다. 다시 시도하세요.",
                                  "Could not delete. Try again.",
                                )}
                              </p>
                            )}
                            <button
                              disabled={busy}
                              onClick={() => askErase(false)}
                            >
                              {tr("취소", "Cancel")}
                            </button>
                            <button
                              disabled={busy}
                              onClick={async () => {
                                wait(true);
                                try {
                                  await invoke("erase_app_session", {
                                    project,
                                    sessionId: selected.id,
                                  });
                                  await load();
                                } catch {
                                  eraseFailed(true);
                                } finally {
                                  wait(false);
                                }
                              }}
                            >
                              {tr(
                                "기기에서 삭제 확인",
                                "Confirm local deletion",
                              )}
                            </button>
                          </div>
                        ) : (
                          <button
                            className="remove"
                            disabled={busy}
                            onClick={() => askErase(true)}
                          >
                            {tr(
                              "기기에서 세션 전체 삭제",
                              "Delete entire session locally",
                            )}
                          </button>
                        )}
                      </div>
                    ) : busy ? (
                      <p role="status">
                        {tr("앱을 확인하고 있어요…", "Checking apps…")}
                      </p>
                    ) : null)}
                </div>
              </div>
            );
          })}
          {more && (
            <button
              className="border"
              disabled={busy}
              onClick={() => void load(undefined, items?.at(-1)?.id)}
            >
              {tr("이전 기록 더 보기", "Load earlier records")}
            </button>
          )}
        </section>
      </div>
    </section>
  );
}
