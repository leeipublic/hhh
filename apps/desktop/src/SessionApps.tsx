import { AppTile, Help } from "./RunningApps";
import { Icon } from "./Icons";
import type { Live, Snapshot } from "./log";
import hhhLogo from "../src-tauri/icons/icon.png";
import { useState, useEffect, useRef, useId } from "react";
import { invoke } from "@tauri-apps/api/core";
import s from "./work.module.css";
type Span = [number, number];
type Item = {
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
const labels: Record<string, string> = {
  ai_native: "AI 중심",
  ai_infrastructure: "AI 실행 환경",
  ai_integrated: "AI 기능 포함",
  general: "범용",
  unknown: "미분류",
  locked: "잠금",
  sleep: "절전",
  session: "사용자 전환",
  permission: "권한 변경",
  lost: "신호 누락",
  stopped: "기록 중단",
  crash: "비정상 종료",
};
export function seconds(v: number | null) {
  if (v === null) return "확인 불가";
  if (v > 0 && v < 1000) return "1초 미만";
  const n = Math.floor(v / 1000);
  return [
    n >= 3600 ? Math.floor(n / 3600) + "시간" : "",
    n >= 60 ? (Math.floor(n / 60) % 60) + "분" : "",
    (n % 60) + "초",
  ]
    .filter(Boolean)
    .join(" ");
}
const stamp = (v: number) =>
  new Date(v).toLocaleTimeString("ko-KR", {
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
            ? "앱 기록 중단 · " + stamp(live.startedAt + live.end)
            : uncertain
              ? "확인 필요 · " + (labels[live.reason ?? ""] ?? "연결 지연")
              : "지금 맨 앞에 있는 앱 · " + (front?.name ?? "확인 불가")}
        </b>
        <small>
          최근 확인{" "}
          {live.lastGood === null
            ? "대기 중"
            : stamp(live.startedAt + live.lastGood)}
        </small>
      </div>
      {uncertain && !live.stopped && (
        <p className="warn">마지막 확인 이후의 앱 상태는 알 수 없어요.</p>
      )}
      {live.apps ? (
        <>
          <div className="grid muted">
            <b>앱 이름</b>
            <b>합계 실행 시간</b>
            <b>
              {live.apps.some((a) => a.active != null)
                ? "활성 조작 시간 (추정)"
                : "맨 앞에 있던 시간"}
            </b>
          </div>
          {live.apps.map((app) => (
            <div className="grid" key={app.id}>
              <div className="appname">
                <AppTile name={app.name} iconKey={app.iconKey} />
                {app.name}
                {!app.open && !live.stopped && !uncertain && " · 닫힘"}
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
          <div className="row">
            <small>시간 계산 방법</small>
            <Help label="시간 계산">
              여러 앱의 실행 시간은 겹칠 수 있어요. 활성 조작 시간은 앱이 맨
              앞에 있고 최근 5초 안에 입력이 감지된 구간의 추정치예요. 확인할 수
              없는 경우 전면 시간만 표시해요.
            </Help>
          </div>
        </>
      ) : (
        <p>앱별 시간을 확인하고 있어요.</p>
      )}
      {live.stopped ? (
        <p>앱 기록 중단 이후는 확인하지 않아요.</p>
      ) : (
        !uncertain &&
        event && (
          <p className="muted">
            최근 변화 ·{" "}
            {event === "start"
              ? "앱 기록을 시작했어요."
              : event === "resume"
                ? "앱 기록을 다시 확인했어요."
                : event === "focus" && front
                  ? front.name + "이 맨 앞으로 왔어요."
                  : "열려 있는 앱이 바뀌었어요."}
          </p>
        )
      )}
      {!!live.gapCount && (
        <details>
          <summary>
            확인하지 못한 구간 {live.gapCount}개 · 최근 10개 보기
          </summary>
          {live.gaps?.map((g, i) => (
            <p key={i}>
              {labels[g.reason]} ·{" "}
              {g.channel === "foreground" ? "맨 앞 앱" : "전체"} ·{" "}
              {stamp(live.startedAt + g.fromMs)} –{" "}
              {g.toMs === null ? "종료 미상" : stamp(live.startedAt + g.toMs)}
            </p>
          ))}
        </details>
      )}
    </div>
  );
}
const total = (list: Span[]) =>
  seconds(list.reduce((sum, [a, b]) => sum + b - a, 0));
function spans(list: Span[]) {
  return list.map(([a, b]) => seconds(a) + "–" + seconds(b)).join(", ");
}
const palette = ["#308368", "#667bc5", "#ce8842", "#ae6d9e", "#2d8ea6"];
function dayOf(start?: number) {
  if (start == null) return "날짜 미상";
  const d = new Date(start),
    now = new Date();
  if (d.toDateString() === now.toDateString()) return "오늘";
  now.setDate(now.getDate() - 1);
  if (d.toDateString() === now.toDateString()) return "어제";
  return d.toLocaleDateString("ko-KR");
}
function interval(x: Item, index: number) {
  if (x.startedAt == null) return "기록 " + index;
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
      : end.toLocaleDateString("ko-KR") + " ";
  return (
    label(start) + " – " + (x.interrupted ? "종료 미상" : date + label(end))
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
      <b>맨 앞에 있던 앱 순서</b>
      {item.end > 0 && (
        <div className="track spanRail" aria-label="앱별 전면 구간">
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
      {!parts.length && <p>맨 앞에 있던 시간이 확인되지 않았어요.</p>}
      {gaps.length > 0 && (
        <small>
          <i className="gap gapKey" />
          사선 ·{" "}
          {gaps.length === 1
            ? (labels[gaps[0].reason] ?? "확인 불가") +
              " " +
              (gaps[0].toMs === null
                ? "종료 미상"
                : seconds(gaps[0].toMs - gaps[0].fromMs))
            : "확인하지 못한 구간 " + gaps.length + "개"}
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
                ? "활성 조작 시간 (추정)"
                : view.startedAt
                  ? "전면 시간"
                  : "앞에"}{" "}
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
              합계 실행 시간{" "}
              {app.durationUnknown ? "확인 불가" : total(app.running)}
            </small>
          </div>
        );
      })}
      {!apps.length && <p>확인한 앱이 없어요.</p>}
      <details>
        <summary>시간대별로 보기</summary>
        <p>
          여러 앱이 함께 열릴 수 있어요. 맨 앞에 있었던 시간은 실제 작업 시간과
          다를 수 있어요.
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
            {labels[g.reason] ?? "확인 불가"} ·{" "}
            {g.channel === "foreground" ? "맨 앞 앱" : "전체"} ·{" "}
            {time(g.fromMs)} – {g.toMs === null ? "종료 미상" : time(g.toMs)}
          </p>
        ))}
        {Object.entries(item.links).map(([id, at]) => (
          <p key={id}>
            파일 기록 {id} · {time(at)}
          </p>
        ))}
      </details>
      <details>
        <summary>앱 분류와 측정 범위</summary>
        {legacy && (
          <p>
            이전 버전의 기록이에요. 지금 같은 이름으로 실행 중인 앱이 하나일 때
            그 아이콘을 표시해요. 당시 앱과 다를 수 있어요.
          </p>
        )}
        <p>
          일반 앱 창을 확인해요. 브라우저 탭이나 숨겨진 앱은 빠질 수 있어요.
          시간은 작업 시작 기준이에요.
        </p>
        {apps.map((a) => (
          <p key={a.id}>
            {a.name} · <strong>{labels[a.category] ?? "미분류"}</strong>
            <br />
            열림 · {spans(a.running) || "확인 불가"}
          </p>
        ))}
        <small>
          {scope} · 분류 목록 v{catalogRevision}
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
            작업 중 열려 있던 앱
          </span>
          <span className="hint">
            {stale
              ? "확인 필요"
              : live?.stopped
                ? "앱 기록 중단"
                : live
                  ? "이번 작업 " + live.count + "개"
                  : tracking
                    ? "이번 작업 꺼짐"
                    : "지난 기록"}{" "}
            · {open ? "접기" : "펼치기"}
          </span>
        </>
      </button>
      <div id={panel} className="detail" hidden={!open}>
        {live ? (
          <LiveTable live={live} stale={!!stale} />
        ) : (
          <p>
            {tracking
              ? "이 작업에서는 앱을 기록하지 않아요."
              : "작업을 시작하면 여기에 앱 기록이 표시돼요."}
          </p>
        )}
        {error && (
          <p role="alert">
            지난 앱 기록을 열 수 없어요.{" "}
            <button onClick={() => load()}>다시 불러오기</button>
          </p>
        )}
        <section className="recap">
          <h3>
            지난 앱 기록
            {items ? " · " + items.length + "건" + (more ? " 이상" : "") : ""}
          </h3>
          {busy && !selected && <p role="status">기록을 불러오고 있어요…</p>}
          {items?.length === 0 && (
            <p className="muted">아직 끝난 앱 기록이 없어요.</p>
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
                        {x.count != null ? "앱 " + x.count + "개" : "앱 보기"}
                        {x.legacy &&
                          !!x.top?.length &&
                          " · " + x.top.map((app) => app.name).join(", ")}
                        {x.reason
                          ? " · " + (labels[x.reason] ?? "확인 불가")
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
                            <p>이 기기에서 해당 세션의 앱 기록을 삭제합니다.</p>
                            {eraseError && (
                              <p role="alert">
                                삭제하지 못했습니다. 다시 시도하세요.
                              </p>
                            )}
                            <button
                              disabled={busy}
                              onClick={() => askErase(false)}
                            >
                              취소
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
                              기기에서 삭제 확인
                            </button>
                          </div>
                        ) : (
                          <button
                            className="remove"
                            disabled={busy}
                            onClick={() => askErase(true)}
                          >
                            기기에서 세션 전체 삭제
                          </button>
                        )}
                      </div>
                    ) : busy ? (
                      <p role="status">앱을 확인하고 있어요…</p>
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
              이전 기록 더 보기
            </button>
          )}
        </section>
      </div>
    </section>
  );
}
