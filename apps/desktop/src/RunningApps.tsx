import { t as localize } from "./i18n.js";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import s from "./work.module.css";

import { Icon } from "./Icons";

import { createPortal } from "react-dom";
import { useId, type ReactNode } from "react";
export function Help({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  const id = useId();
  const [open, set] = useState(false),
    pinned = useRef(false),
    timer = useRef<number>(0);
  const trigger = useRef<HTMLButtonElement>(null),
    tip = useRef<HTMLDivElement>(null);
  function close() {
    clearTimeout(timer.current);
    pinned.current = false;
    set(false);
  }
  function leave() {
    clearTimeout(timer.current);
    if (!pinned.current) timer.current = window.setTimeout(close, 180);
  }
  useLayoutEffect(() => {
    if (!open) return;
    function position() {
      const el = tip.current,
        rect = trigger.current?.getBoundingClientRect();
      if (!rect || !el) return;
      el.style.left =
        Math.max(10, Math.min(innerWidth - el.offsetWidth - 10, rect.left)) +
        "px";
      el.style.top =
        Math.max(
          10,
          Math.min(
            innerHeight - el.offsetHeight - 10,
            rect.top > el.offsetHeight + 12
              ? rect.top - el.offsetHeight - 5
              : rect.bottom + 5,
          ),
        ) + "px";
    }
    function outside(e: Event) {
      if (
        !trigger.current?.contains(e.target as Node) &&
        !tip.current?.contains(e.target as Node)
      )
        close();
    }
    function escape(e: KeyboardEvent) {
      if (e.key === "Escape") {
        e.stopPropagation();
        e.preventDefault();
        close();
      }
    }
    position();
    window.addEventListener("resize", position);
    document.addEventListener("scroll", position, true);
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("resize", position);
      document.removeEventListener("scroll", position, true);
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("keydown", escape, true);
    };
  }, [open, children]);
  useLayoutEffect(() => () => clearTimeout(timer.current), []);
  return (
    <>
      <button
        type="button"
        className="question"
        ref={trigger}
        aria-label={label + localize("runningApps.help")}
        aria-expanded={open}
        aria-describedby={open ? id : undefined}
        onMouseEnter={() => {
          clearTimeout(timer.current);
          timer.current = window.setTimeout(() => set(true), 300);
        }}
        onMouseLeave={leave}
        onFocus={() => {
          clearTimeout(timer.current);
          set(true);
        }}
        onBlur={() => {
          if (!pinned.current) leave();
        }}
        onClick={() => {
          if (pinned.current) close();
          else {
            clearTimeout(timer.current);
            pinned.current = true;
            set(true);
          }
        }}
      >
        <span aria-hidden="true">?</span>
      </button>
      {open &&
        createPortal(
          <div
            ref={tip}
            className="studio helpBubble floatingHelp"
            role="tooltip"
            id={id}
            onMouseEnter={() => clearTimeout(timer.current)}
            onMouseLeave={leave}
          >
            {children}
          </div>,
          trigger.current?.closest("dialog") ?? document.body,
        )}
    </>
  );
}
const images = new Map<string, Promise<string | null>>();
function picture(key: string) {
  let pending = images.get(key);
  if (!pending) {
    if (images.size >= 128) images.delete(images.keys().next().value!);
    pending = invoke<string | null>("app_icon", { key })
      .then(async (url) => {
        if (!url?.startsWith("data:image/png;base64,")) return null;
        const image = new Image();
        image.src = url;
        await image.decode();
        return url;
      })
      .catch(() => null);
    images.set(key, pending);
    void pending.then((value) => {
      if (!value && images.get(key) === pending) images.delete(key);
    });
  }
  return pending;
}
export function AppTile({
  name,
  iconKey,
}: {
  name: string;
  iconKey?: string | null;
}) {
  const [image, show] = useState<{ key: string; url: string }>();
  useEffect(() => {
    if (!iconKey) return;
    let active = true;
    const key = iconKey;
    let timer: number | undefined;
    // A transient shell failure must not leave a mounted tile blank forever.
    // Bound the retries independently of the frequent running-app snapshots.
    const delays = [350, 1500, 5000];
    async function load(attempt: number) {
      const url = await picture(key);
      if (!active) return;
      if (url) show({ key, url });
      else if (attempt < delays.length)
        timer = window.setTimeout(
          () => void load(attempt + 1),
          delays[attempt],
        );
    }
    void load(0);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [iconKey]);
  return (
    <span aria-hidden="true" className="tile" title={name}>
      {image && image.key === iconKey ? (
        <img alt="" src={image.url} onError={() => show(undefined)} />
      ) : (
        <Icon name="tile" />
      )}
    </span>
  );
}

// The list never requests consent or starts a sampler.
export function RunningApps({
  collapsible,
  apps,
  recording,
  unsupported,
  offline,
}: {
  collapsible: boolean;
  apps: (string | { name: string; iconKey?: string | null })[];
  recording: boolean;
  // Why this build cannot record apps at all, if it cannot.
  unsupported?: string;
  offline: boolean;
}) {
  const [expanded, setExpanded] = useState(true);
  const list = useId();
  const open = !collapsible || expanded;
  const label = localize("runningApps.runningApps");
  return (
    <section className="group" data-collapsed={!open}>
      <div className="helpLine">
        <h2>
          {collapsible ? (
            <button
              type="button"
              className="appsToggle"
              aria-controls={list}
              aria-expanded={open}
              onClick={() => setExpanded(!expanded)}
            >
              <Icon name={open ? "down" : "arrow"} />
              {label}
            </button>
          ) : (
            label
          )}
        </h2>
        <Help label={label}>
          {" "}
          <b>{localize("runningApps.appsCurrentlyOpen")}</b>
          <p>
            {localize(
              "runningApps.appearingHereDoesNotAutomaticallyRecordUsage",
            )}
          </p>
          <p>
            {offline
              ? localize("runningApps.appRecordingStatusUnavailable")
              : recording
                ? localize("runningApps.appNamesAndRuntimeAreRecordedFor")
                : (unsupported ??
                  localize("runningApps.appRecordingIsOffForThisProject"))}
          </p>
          <p>{localize("runningApps.withPermissionRecentInputIsUsedTo")}</p>
        </Help>
      </div>
      <div className="openApps" id={list} hidden={!open}>
        {offline ? (
          <small>{localize("runningApps.appListUnavailable")}</small>
        ) : apps.length ? (
          apps.map((entry) => {
            const { name, iconKey } =
              typeof entry === "string"
                ? { name: entry, iconKey: null }
                : entry;
            return (
              <div className="appname" key={iconKey ?? name}>
                <AppTile name={name} iconKey={iconKey} />
                {name}
              </div>
            );
          })
        ) : (
          <small>{localize("runningApps.noAppsDetected")}</small>
        )}
      </div>
    </section>
  );
}

type App = {
  token: string;
  name: string;
  mode: "off" | "once" | "remember";
  seconds: number | null;
};
type Confirmation =
  | { kind: "activity_delete"; token: string }
  | { kind: "activity_reset"; erase: boolean };
type Action =
  | Confirmation
  | { kind: "activity_grant"; token: string; remember: boolean }
  | { kind: "activity_revoke"; token: string };
type View = { apps: App[]; message: string; canManage?: boolean };
const retry = () =>
  localize("runningApps.couldNotCheckActivityStatusCheckSupport");
const expired = () =>
  localize("runningApps.checkSupportToSeeActivityTimeAgain");
const empty = (message: string): View => ({ apps: [], message });
const unavailable = (reason: unknown) =>
  empty(
    reason === "session_unverified"
      ? localize("runningApps.noActivityMeasurementBecauseLockOrSleep")
      : localize("runningApps.noActivityMeasurementBecauseThisSessionCould"),
  );

// Only a fresh available response can expose app controls or today's estimate.
function snapshot(raw: unknown, action?: Action): View {
  if (!action && (raw === null || typeof raw === "string"))
    return unavailable(raw);
  if (!raw || typeof raw !== "object") throw Error();
  const { status, reason, apps, canManage } = raw as Record<string, unknown>;
  if (
    !Array.isArray(apps) ||
    (canManage !== undefined && typeof canManage !== "boolean")
  )
    throw Error();
  const manage = canManage === true;
  const reset = action?.kind === "activity_reset";
  if (reset && apps.some((app) => app?.mode !== "off")) throw Error();
  const done = reset
    ? action.erase
      ? localize("runningApps.activityRecordsForAllAppsDeleted")
      : localize("runningApps.permissionRevokedForAllAppsExistingRecords")
    : "";
  if (status === "disabled" || status === "interrupted") {
    if (action && !reset) throw Error();
    if (
      reason !== null &&
      reason !== "session_unverified" &&
      reason !== "session_unavailable"
    )
      throw Error();
    const message =
      status === "disabled"
        ? unavailable(reason).message
        : localize("runningApps.activityMeasurementStoppedCheckSupportAgain");
    return {
      apps: [],
      canManage: manage,
      message: done ? done + " " + message : message,
    };
  }
  if (status !== "available" || reason !== null) throw Error();
  const seen = new Set<string>();
  const names = new Set<string>();
  const candidates: App[] = apps.map(({ token, name, mode, seconds }) => {
    if (
      typeof token !== "string" ||
      !token.trim() ||
      seen.has(token) ||
      typeof name !== "string" ||
      !name.trim() ||
      names.has(name.trim().normalize("NFC").toLowerCase()) ||
      /[\/\\\u0000-\u001f]/.test(name) ||
      !["off", "once", "remember"].includes(mode) ||
      !(seconds === null || (Number.isSafeInteger(seconds) && seconds >= 0))
    )
      throw Error();
    names.add(name.trim().normalize("NFC").toLowerCase());
    seen.add(token);
    return { token, name, mode, seconds: mode === "off" ? null : seconds };
  });
  if (action && action.kind !== "activity_reset") {
    const app = candidates.find((a) => a.token === action.token);
    if (!app) throw Error();
    if (
      action.kind === "activity_grant" &&
      app.mode !== (action.remember ? "remember" : "once")
    )
      throw Error();
    if (action.kind !== "activity_grant" && app.mode !== "off") throw Error();
  }
  const message =
    action?.kind === "activity_delete"
      ? localize("runningApps.permissionRevokedAndAllActivityRecordsDeleted")
      : action?.kind === "activity_revoke"
        ? localize("runningApps.permissionRevokedExistingRecordsRemainOnThis")
        : action?.kind === "activity_grant"
          ? localize("runningApps.activityMeasurementAllowedForTheSelectedApp")
          : candidates.length
            ? localize("runningApps.appPermissionsChecked")
            : localize("runningApps.noAppsAvailableForMeasurement");
  return { apps: candidates, canManage: manage, message: done || message };
}
function estimate(seconds: number) {
  if (seconds < 60) return localize("runningApps.appActivityTodayUnder1Min");
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  return (
    localize("runningApps.appActivityTodayAbout") +
    [
      hours && hours + localize("runningApps.hr"),
      minutes % 60 && (minutes % 60) + localize("runningApps.min"),
    ]
      .filter(Boolean)
      .join(" ")
  );
}
const ttl = 30000;
export function ActivitySupport({
  offline = false,
  compact,
}: {
  offline?: boolean;
  compact?: boolean;
}) {
  const [view, show] = useState<View>(empty(""));
  const [confirm, ask] = useState<Confirmation>();
  const [changing, setChanging] = useState(false);
  const request = useRef(0);
  const validUntil = useRef(0);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLElement>(null);
  const timer = useRef<number | undefined>(undefined);
  const pending = useRef(false);
  function invalidate(text: string) {
    request.current++;
    window.clearTimeout(timer.current);
    validUntil.current = 0;
    pending.current = false;
    setChanging(false);
    show(empty(text));
    ask(undefined);
    if (panel.current?.contains(document.activeElement))
      button.current?.focus({ preventScroll: true });
  }
  useLayoutEffect(() => {
    if (offline) invalidate("");
    const conceal = () => {
      if (request.current) invalidate(expired());
    };
    const visibility = () => {
      if (document.hidden) conceal();
    };
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("pagehide", conceal);
    window.addEventListener("blur", conceal);
    return () => {
      request.current++;
      window.clearTimeout(timer.current);
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("pagehide", conceal);
      window.removeEventListener("blur", conceal);
    };
  }, [offline]);
  async function check(action?: Action) {
    if (offline || pending.current || document.hidden) return;
    if (
      action &&
      ((action.kind === "activity_reset"
        ? !view.canManage
        : !view.apps.some((app) => app.token === action.token)) ||
        Date.now() >= validUntil.current)
    )
      return invalidate(expired());
    invalidate(
      action
        ? localize("runningApps.updatingPermissions")
        : localize("runningApps.checkingActivitySupport"),
    );
    const id = request.current;
    const started = Date.now();
    const midnight = new Date(started).setHours(24, 0, 0, 0);

    pending.current = !!action;
    setChanging(!!action);
    timer.current = window.setTimeout(() => {
      if (request.current === id) invalidate(retry());
    }, 10000);
    try {
      const raw = action
        ? await invoke<unknown>(
            action.kind,
            action.kind === "activity_grant"
              ? { token: action.token, remember: action.remember }
              : action.kind === "activity_reset"
                ? { erase: action.erase }
                : { token: action.token },
          )
        : await invoke<unknown>("activity_support");
      if (id !== request.current || document.hidden) return;
      // Never label yesterday’s estimate as today’s after a suspended timer.
      const now = Date.now();
      if (now < started || now >= midnight || now - started >= 10000)
        return invalidate(expired());
      const next = snapshot(raw, action);
      window.clearTimeout(timer.current);
      show(next);
      if (next.apps.length || next.canManage) {
        validUntil.current = Math.min(midnight, now + ttl);
        timer.current = window.setTimeout(
          () => invalidate(expired()),
          validUntil.current - now,
        );
      }
    } catch {
      if (id === request.current) invalidate(retry());
    } finally {
      if (action && request.current === id) {
        pending.current = false;
        setChanging(false);
      }
    }
  }
  const cancel = () => {
    ask(undefined);
    button.current?.focus();
  };
  return (
    <section
      className={s.exclusions}
      aria-label={localize("runningApps.appActivityTime")}
      ref={panel}
    >
      <button
        type="button"
        ref={button}
        aria-disabled={changing || offline}
        onClick={() => void check()}
      >
        {compact
          ? localize("runningApps.checkTimeTrackingSupportByApp")
          : localize("runningApps.checkActivitySupport")}
      </button>
      {offline && (
        <p role="status">{localize("runningApps.reconnectAndTryAgain")}</p>
      )}
      {view.message && <p role="status">{view.message}</p>}
      {view.apps.length > 0 && (
        <small>
          {localize("runningApps.estimatesTodaySUsageOfSelectedApps")}
        </small>
      )}
      {view.apps.map(({ token, name, mode, seconds }) => (
        <div className={s.consent} key={token} role="group" aria-label={name}>
          <div>
            <strong>{name}</strong>
            <span>
              {mode === "off"
                ? localize("runningApps.off")
                : mode === "once"
                  ? localize("runningApps.allowedThisLaunch")
                  : localize("runningApps.alwaysAllowed")}
            </span>
          </div>
          {mode !== "off" && (
            <p>
              {seconds === null
                ? localize("runningApps.noActivityTimeYet")
                : estimate(seconds)}
            </p>
          )}
          {confirm?.kind === "activity_delete" && confirm.token === token ? (
            <>
              <p>
                {localize(
                  "runningApps.revokePermissionAndPermanentlyDeleteAllRecords",
                )}
              </p>
              {/* Replace the action buttons so Enter cannot confirm a deletion by key repeat. */}
              <div key="confirm">
                <button autoFocus onClick={cancel}>
                  {localize("runningApps.cancel")}
                </button>
                <button
                  onClick={() => void check({ kind: "activity_delete", token })}
                >
                  {localize("runningApps.confirmDeletion")}
                </button>
              </div>
            </>
          ) : (
            <div>
              {mode === "off" ? (
                <>
                  <button
                    onClick={() =>
                      void check({
                        kind: "activity_grant",
                        token,
                        remember: false,
                      })
                    }
                  >
                    {localize("runningApps.allowThisLaunch")}
                  </button>
                  <button
                    onClick={() =>
                      void check({
                        kind: "activity_grant",
                        token,
                        remember: true,
                      })
                    }
                  >
                    {localize("runningApps.alwaysAllow")}
                  </button>
                </>
              ) : (
                <button
                  onClick={() => void check({ kind: "activity_revoke", token })}
                >
                  {localize("runningApps.revokePermission")}
                </button>
              )}
              <button onClick={() => ask({ kind: "activity_delete", token })}>
                {localize("runningApps.deleteRecords")}
              </button>
            </div>
          )}
        </div>
      ))}
      {view.canManage && (
        <div
          role="group"
          aria-label={localize("runningApps.manageAllApps")}
          className={s.consent}
        >
          {confirm?.kind === "activity_reset" ? (
            <>
              <p>
                {confirm.erase
                  ? localize(
                      "runningApps.revokeAllPermissionsAndPermanentlyDeleteAll",
                    )
                  : localize(
                      "runningApps.revokePermissionsForAllAppsIncludingClosed",
                    )}
              </p>
              {/* Replace the action buttons so Enter cannot confirm a deletion by key repeat. */}
              <div key="confirm">
                <button autoFocus onClick={cancel}>
                  {localize("runningApps.cancel")}
                </button>
                <button onClick={() => void check(confirm)}>
                  {confirm.erase
                    ? localize("runningApps.confirmDeleteAll")
                    : localize("runningApps.confirmRevokeAll")}
                </button>
              </div>
            </>
          ) : (
            <>
              <strong>
                {localize("runningApps.manageAllAppsOnThisDevice")}
              </strong>
              <div>
                <button
                  onClick={() => ask({ kind: "activity_reset", erase: false })}
                >
                  {localize("runningApps.revokeAllPermissions")}
                </button>
                <button
                  onClick={() => ask({ kind: "activity_reset", erase: true })}
                >
                  {localize("runningApps.deleteAllAppRecords")}
                </button>
              </div>
            </>
          )}
        </div>
      )}
    </section>
  );
}
