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
      {" "}
      <button
        className="question"
        ref={trigger}
        aria-label={label + " 도움말"}
        aria-expanded={open}
        aria-describedby={open ? id : undefined}
        onMouseEnter={() => {
          clearTimeout(timer.current);
          timer.current = window.setTimeout(() => set(true), 300);
        }}
        onMouseLeave={leave}
        onFocus={() => set(true)}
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
        <span>?</span>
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
    pending = invoke<string | null>("app_icon", { key }).catch(() => null);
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
    void picture(iconKey).then((url) => {
      if (active && url?.startsWith("data:image/png;base64,"))
        show({ key: iconKey, url });
    });
    return () => {
      active = false;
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
  offline,
}: {
  collapsible: boolean;
  apps: (string | { name: string; iconKey?: string | null })[];
  recording: boolean;
  offline: boolean;
}) {
  const Group = collapsible ? "details" : "section";
  return (
    <Group className="group" open={collapsible || undefined}>
      {collapsible && <summary>실행 중인 앱</summary>}
      <div className="row">
        {!collapsible && <h2>실행 중인 앱</h2>}
        <Help label="실행 중인 앱">
          {" "}
          <b>지금 열려 있는 앱이에요.</b>
          <p>목록에 보여도 사용 시간이 자동으로 기록되지는 않아요.</p>
          <p>
            {offline
              ? "앱 기록 상태를 확인할 수 없어요."
              : recording
                ? "이번 작업에서 앱 이름과 열려 있던 시간을 함께 기록해요."
                : "지금 이 프로젝트의 앱 기록은 꺼져 있어요."}
          </p>
          <p>앱 기록을 허용하면 최근 입력을 기준으로 조작 시간을 추정해요.</p>
        </Help>
      </div>{" "}
      <div className="openApps">
        {offline ? (
          <small>앱 목록을 확인할 수 없어요.</small>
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
          <small>현재 확인한 앱이 없어요.</small>
        )}
      </div>
    </Group>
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
const retry =
  "활동 시간 상태를 확인하지 못했습니다. 지원 여부를 다시 확인하세요.";
const expired = "활동 시간 정보를 다시 보려면 지원 여부를 확인하세요.";
const empty = (message: string): View => ({ apps: [], message });
const unavailable = (reason: unknown) =>
  empty(
    reason === "session_unverified"
      ? "잠금·절전 전환을 확인할 수 없어 활동 시간을 측정하지 않습니다."
      : "현재 세션을 확인할 수 없어 활동 시간을 측정하지 않습니다.",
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
      ? "모든 앱의 활동 기록을 삭제했습니다."
      : "모든 앱의 허용을 철회했습니다. 기존 기록은 유지됩니다."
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
        : "활동 시간 측정이 중단되었습니다. 지원 여부를 다시 확인하세요.";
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
      ? "이 앱의 허용을 철회하고 모든 날짜의 기록을 삭제했습니다."
      : action?.kind === "activity_revoke"
        ? "허용을 철회했습니다. 기존 기록은 기기에 남습니다."
        : action?.kind === "activity_grant"
          ? "선택한 앱의 활동 시간 측정을 허용했습니다."
          : candidates.length
            ? "앱별 허용 상태를 확인했습니다."
            : "현재 측정을 허용할 수 있는 앱이 없습니다.";
  return { apps: candidates, canManage: manage, message: done || message };
}
function estimate(seconds: number) {
  if (seconds < 60) return "오늘 앱 활동 1분 미만";
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  return (
    "오늘 앱 활동 약 " +
    [hours && hours + "시간", minutes % 60 && (minutes % 60) + "분"]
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
      if (request.current) invalidate(expired);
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
      return invalidate(expired);
    invalidate(
      action
        ? "허용 상태를 변경하고 있습니다."
        : "활동 시간 지원 여부를 확인하고 있습니다.",
    );
    const id = request.current;
    const started = Date.now();
    const midnight = new Date(started).setHours(24, 0, 0, 0);

    pending.current = !!action;
    setChanging(!!action);
    timer.current = window.setTimeout(() => {
      if (request.current === id) invalidate(retry);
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
        return invalidate(expired);
      const next = snapshot(raw, action);
      window.clearTimeout(timer.current);
      show(next);
      if (next.apps.length || next.canManage) {
        validUntil.current = Math.min(midnight, now + ttl);
        timer.current = window.setTimeout(
          () => invalidate(expired),
          validUntil.current - now,
        );
      }
    } catch {
      if (id === request.current) invalidate(retry);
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
    <section className={s.exclusions} aria-label="앱 활동 시간" ref={panel}>
      <button
        type="button"
        ref={button}
        aria-disabled={changing || offline}
        onClick={() => void check()}
      >
        {compact ? "앱별 시간 측정 가능 여부 확인" : "활동 시간 지원 확인"}
      </button>
      {offline && <p role="status">연결을 복구한 뒤 다시 확인하세요.</p>}
      {view.message && <p role="status">{view.message}</p>}
      {view.apps.length > 0 && (
        <small>
          선택한 앱을 사용한 시간을 오늘 기준으로 추정합니다. 폴더 기록과
          별개이며 이 기기에만 저장됩니다. 계속 허용하면 다음 실행에도
          적용됩니다. 지원 확인을 누르면 갱신됩니다.
        </small>
      )}
      {view.apps.map(({ token, name, mode, seconds }) => (
        <div className={s.consent} key={token} role="group" aria-label={name}>
          <div>
            <strong>{name}</strong>
            <span>
              {mode === "off"
                ? "꺼짐"
                : mode === "once"
                  ? "이번 실행만 허용 중"
                  : "계속 허용 중"}
            </span>
          </div>
          {mode !== "off" && (
            <p>
              {seconds === null
                ? "아직 확인된 활동 시간이 없습니다."
                : estimate(seconds)}
            </p>
          )}
          {confirm?.kind === "activity_delete" && confirm.token === token ? (
            <>
              <p>
                허용을 철회하고 이 앱의 모든 날짜 기록을 삭제합니다. 되돌릴 수
                없습니다.
              </p>
              {/* Replace the action buttons so Enter cannot confirm a deletion by key repeat. */}
              <div key="confirm">
                <button autoFocus onClick={cancel}>
                  취소
                </button>
                <button
                  onClick={() => void check({ kind: "activity_delete", token })}
                >
                  삭제 확인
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
                    이번 실행만 허용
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
                    계속 허용
                  </button>
                </>
              ) : (
                <button
                  onClick={() => void check({ kind: "activity_revoke", token })}
                >
                  허용 철회
                </button>
              )}
              <button onClick={() => ask({ kind: "activity_delete", token })}>
                기록 삭제
              </button>
            </div>
          )}
        </div>
      ))}
      {view.canManage && (
        <div role="group" aria-label="전체 앱 관리" className={s.consent}>
          {confirm?.kind === "activity_reset" ? (
            <>
              <p>
                {confirm.erase
                  ? "이 기기에서 모든 앱의 허용을 철회하고 모든 날짜의 활동 기록을 삭제합니다. 되돌릴 수 없습니다."
                  : "종료된 앱을 포함해 모든 앱의 허용을 철회합니다. 기존 기록은 유지됩니다."}
              </p>
              {/* Replace the action buttons so Enter cannot confirm a deletion by key repeat. */}
              <div key="confirm">
                <button autoFocus onClick={cancel}>
                  취소
                </button>
                <button onClick={() => void check(confirm)}>
                  {confirm.erase ? "전체 삭제 확인" : "전체 철회 확인"}
                </button>
              </div>
            </>
          ) : (
            <>
              <strong>이 기기의 전체 앱 관리</strong>
              <div>
                <button
                  onClick={() => ask({ kind: "activity_reset", erase: false })}
                >
                  모든 앱 허용 철회
                </button>
                <button
                  onClick={() => ask({ kind: "activity_reset", erase: true })}
                >
                  모든 앱 기록 삭제
                </button>
              </div>
            </>
          )}
        </div>
      )}
    </section>
  );
}
