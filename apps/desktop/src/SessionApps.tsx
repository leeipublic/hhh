import { t as localize, locale } from "./i18n.js";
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
  ai_native: localize("sessionApps.aiFocused"),
  ai_infrastructure: localize("sessionApps.aiRuntime"),
  ai_integrated: localize("sessionApps.includesAI"),
  general: localize("sessionApps.general"),
  unknown: localize("sessionApps.unclassified"),
  locked: localize("sessionApps.locked"),
  sleep: localize("sessionApps.sleep"),
  session: localize("sessionApps.userSwitch"),
  permission: localize("sessionApps.permissionChanged"),
  lost: localize("sessionApps.signalLost"),
  stopped: localize("sessionApps.recordingStopped"),
  crash: localize("sessionApps.unexpectedExit"),
});
export function seconds(v: number | null) {
  if (v === null) return localize("sessionApps.unknown");
  if (v > 0 && v < 1000) return localize("sessionApps.under1S");
  const n = Math.floor(v / 1000);
  return [
    n >= 3600 ? Math.floor(n / 3600) + localize("sessionApps.hr") : "",
    n >= 60 ? (Math.floor(n / 60) % 60) + localize("sessionApps.min") : "",
    (n % 60) + localize("sessionApps.s"),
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
            ? localize("sessionApps.appRecordingStopped") +
              stamp(live.startedAt + live.end)
            : uncertain
              ? localize("sessionApps.checkNeeded") +
                (labels()[live.reason ?? ""] ??
                  localize("sessionApps.connectionDelayed"))
              : localize("sessionApps.foregroundApp") +
                (front?.name ?? localize("sessionApps.unknown"))}
        </b>
        <small>
          {localize("sessionApps.lastCheck")}{" "}
          {live.lastGood === null
            ? localize("sessionApps.waiting")
            : stamp(live.startedAt + live.lastGood)}
        </small>
      </div>
      {uncertain && !live.stopped && (
        <p className="warn">
          {localize("sessionApps.appStatusUnknownSinceTheLastCheck")}
        </p>
      )}
      {live.apps ? (
        <>
          <div className="grid muted">
            <b>{localize("sessionApps.appName")}</b>
            <b>{localize("sessionApps.totalRuntime")}</b>
            <b>
              {live.apps.some((a) => a.active != null)
                ? localize("sessionApps.interactionEst")
                : localize("sessionApps.foregroundTime")}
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
                  localize("sessionApps.closed")}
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
            <small>{localize("sessionApps.howTimeIsCalculated")}</small>
            <Help label={localize("sessionApps.timing")}>
              {localize(
                "sessionApps.appRuntimesCanOverlapInteractionTimeEstimates",
              )}
            </Help>
          </div>
        </>
      ) : (
        <p>{localize("sessionApps.checkingAppTimes")}</p>
      )}
      {live.stopped ? (
        <p>{localize("sessionApps.noChecksAfterAppRecordingStops")}</p>
      ) : (
        !uncertain &&
        event && (
          <p className="muted">
            {localize("sessionApps.latest")}{" "}
            {event === "start"
              ? localize("sessionApps.appRecordingStarted")
              : event === "resume"
                ? localize("sessionApps.appRecordsRechecked")
                : event === "focus" && front
                  ? front.name + localize("sessionApps.movedToTheFront")
                  : localize("sessionApps.openAppsChanged")}
          </p>
        )
      )}
      {!!live.gapCount && (
        <details>
          <summary>
            {localize("sessionApps.unknownIntervals")} {live.gapCount}
            {localize("sessionApps.showLast10")}
          </summary>
          {live.gaps?.map((g, i) => (
            <p key={i}>
              {labels()[g.reason]} ·{" "}
              {g.channel === "foreground"
                ? localize("sessionApps.foregroundApp2")
                : localize("sessionApps.all")}{" "}
              · {stamp(live.startedAt + g.fromMs)} –{" "}
              {g.toMs === null
                ? localize("sessionApps.endUnknown")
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
  if (start == null) return localize("sessionApps.unknownDate");
  const d = new Date(start),
    now = new Date();
  if (d.toDateString() === now.toDateString())
    return localize("sessionApps.today");
  now.setDate(now.getDate() - 1);
  if (d.toDateString() === now.toDateString())
    return localize("sessionApps.yesterday");
  return d.toLocaleDateString(locale());
}
function interval(x: Item, index: number) {
  if (x.startedAt == null) return localize("sessionApps.record") + index;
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
    (x.interrupted ? localize("sessionApps.endUnknown") : date + label(end))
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
      <b>{localize("sessionApps.foregroundAppSequence")}</b>
      {item.end > 0 && (
        <div
          className="track spanRail"
          aria-label={localize("sessionApps.foregroundPeriodsByApp")}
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
        <p>{localize("sessionApps.noForegroundTimeDetected")}</p>
      )}
      {gaps.length > 0 && (
        <small>
          <i className="gap gapKey" />
          {localize("sessionApps.hatching")}{" "}
          {gaps.length === 1
            ? (labels()[gaps[0].reason] ?? localize("sessionApps.unknown")) +
              " " +
              (gaps[0].toMs === null
                ? localize("sessionApps.endUnknown")
                : seconds(gaps[0].toMs - gaps[0].fromMs))
            : localize("sessionApps.unknownPeriods") +
              gaps.length +
              localize("affix.items")}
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
                ? localize("sessionApps.interactionEst")
                : view.startedAt
                  ? localize("sessionApps.inFront")
                  : localize("sessionApps.foreground")}{" "}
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
              {localize("sessionApps.totalRuntime")}{" "}
              {app.durationUnknown
                ? localize("sessionApps.unknown")
                : total(app.running)}
            </small>
          </div>
        );
      })}
      {!apps.length && <p>{localize("sessionApps.noAppsDetected")}</p>}
      <details>
        <summary>{localize("sessionApps.viewByTime")}</summary>
        <p>{localize("sessionApps.appsCanBeOpenAtTheSame")}</p>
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
            {labels()[g.reason] ?? localize("sessionApps.unknown")} ·{" "}
            {g.channel === "foreground"
              ? localize("sessionApps.foregroundApp2")
              : localize("sessionApps.all")}{" "}
            · {time(g.fromMs)} –{" "}
            {g.toMs === null
              ? localize("sessionApps.endUnknown")
              : time(g.toMs)}
          </p>
        ))}
        {Object.entries(item.links).map(([id, at]) => (
          <p key={id}>
            {localize("sessionApps.fileRecords")} {id} · {time(at)}
          </p>
        ))}
      </details>
      <details>
        <summary>{localize("sessionApps.appCategoriesAndScope")}</summary>
        {legacy && (
          <p>{localize("sessionApps.earlierRecordWhenJustOneRunningApp")}</p>
        )}
        <p>{localize("sessionApps.checksOrdinaryAppWindowsBrowserTabsOr")}</p>
        {apps.map((a) => (
          <p key={a.id}>
            {a.name} ·{" "}
            <strong>
              {labels()[a.category] ?? localize("sessionApps.unclassified")}
            </strong>
            <br />
            {localize("sessionApps.open")}{" "}
            {spans(a.running) || localize("sessionApps.unknown")}
          </p>
        ))}
        <small>
          {scope} {localize("sessionApps.categoryListV")}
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
            {localize("sessionApps.appsOpenDuringWork")}
          </span>
          <span className="hint">
            {stale
              ? localize("sessionApps.checkNeeded2")
              : live?.stopped
                ? localize("sessionApps.appRecordingStopped2")
                : live
                  ? localize("sessionApps.thisSession") +
                    live.count +
                    localize("affix.items")
                  : tracking
                    ? localize("sessionApps.offThisSession")
                    : localize("sessionApps.pastRecords")}{" "}
            ·{" "}
            {open
              ? localize("sessionApps.collapse")
              : localize("sessionApps.expand")}
          </span>
        </>
      </button>
      <div id={panel} className="detail" hidden={!open}>
        {live ? (
          <LiveTable live={live} stale={!!stale} />
        ) : (
          <p>
            {tracking
              ? localize("sessionApps.appRecordingIsOffForThisSession")
              : localize("sessionApps.appRecordsAppearHereWhenYouStart")}
          </p>
        )}
        {error && (
          <p role="alert">
            {localize("sessionApps.couldNotOpenPastAppRecords")}{" "}
            <button onClick={() => load()}>
              {localize("sessionApps.reload")}
            </button>
          </p>
        )}
        <section className="recap">
          <h3>
            {localize("sessionApps.pastAppRecords")}
            {items
              ? " · " +
                items.length +
                localize("affix.records") +
                (more ? localize("affix.atLeast") : "")
              : ""}
          </h3>
          {busy && !selected && (
            <p role="status">{localize("sessionApps.loadingRecords")}</p>
          )}
          {items?.length === 0 && (
            <p className="muted">
              {localize("sessionApps.noCompletedAppRecordsYet")}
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
                          ? localize("sessionApps.apps") +
                            x.count +
                            localize("affix.items")
                          : localize("sessionApps.viewApps")}
                        {x.legacy &&
                          !!x.top?.length &&
                          " · " + x.top.map((app) => app.name).join(", ")}
                        {x.reason
                          ? " · " +
                            (labels()[x.reason] ??
                              localize("sessionApps.unknown"))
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
                            <p>{wording("sessionApps.delete")}</p>
                            {eraseError && (
                              <p role="alert">
                                {wording("sessionApps.deleteFailed")}
                              </p>
                            )}
                            <button
                              disabled={busy}
                              onClick={() => askErase(false)}
                            >
                              {localize("sessionApps.cancel")}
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
                              {localize("sessionApps.confirmLocalDeletion")}
                            </button>
                          </div>
                        ) : (
                          <button
                            className="remove"
                            disabled={busy}
                            onClick={() => askErase(true)}
                          >
                            {localize("sessionApps.deleteEntireSessionLocally")}
                          </button>
                        )}
                      </div>
                    ) : busy ? (
                      <p role="status">
                        {localize("sessionApps.checkingApps")}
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
              {localize("sessionApps.loadEarlierRecords")}
            </button>
          )}
        </section>
      </div>
    </section>
  );
}
