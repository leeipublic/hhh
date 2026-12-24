import { useLayoutEffect, useRef, useState } from "react";
import { media, type Target } from "./media";
import { sequence } from "./timeline";

// The host draws over the webview. Use viewport fractions for Retina, zoom
// and different Windows display scales. Clip to scrolling ancestors too.
function placement(el: HTMLElement, reveal = false) {
  const hidden = [0, 0, 0, 0, 0, 0, 0, 0];
  if (
    document.hidden ||
    !innerWidth ||
    !innerHeight ||
    el.closest("[hidden],[inert]") ||
    document.querySelector('dialog[open], [aria-modal="true"]:not([hidden])')
  )
    return hidden;
  // The controls can remain reachable after scrolling the picture away.
  // Only an explicit play may reveal it. Measure after the synchronous scroll
  // so the native view and the play request agree even before the next frame.
  if (reveal)
    el.scrollIntoView({
      block: "nearest",
      inline: "nearest",
      behavior: "instant",
    });
  const r = el.getBoundingClientRect();
  let left = Math.max(0, r.left),
    top = Math.max(0, r.top),
    right = Math.min(innerWidth, r.right),
    bottom = Math.min(innerHeight, r.bottom);
  for (let p = el.parentElement; p; p = p.parentElement) {
    const style = getComputedStyle(p);
    if (style.overflowX === "visible" && style.overflowY === "visible")
      continue;
    const b = p.getBoundingClientRect();
    left = Math.max(left, b.left + p.clientLeft);
    top = Math.max(top, b.top + p.clientTop);
    right = Math.min(right, b.left + p.clientLeft + p.clientWidth);
    bottom = Math.min(bottom, b.top + p.clientTop + p.clientHeight);
  }
  if (right <= left || bottom <= top) return hidden;
  return [
    r.x / innerWidth,
    r.y / innerHeight,
    r.width / innerWidth,
    r.height / innerHeight,
    left / innerWidth,
    top / innerHeight,
    (right - left) / innerWidth,
    (bottom - top) / innerHeight,
  ];
}

type State = { at: number; state: string };

export function usePlayback(selection?: { at: number }, target?: Target) {
  const surface = useRef<HTMLDivElement>(null);
  const toggle = useRef<(() => void) | null>(null);
  const [status, setStatus] = useState<State>();
  const [attempt, retry] = useState(0);
  const { track, render } = target ?? {};
  useLayoutEffect(() => {
    const at = selection?.at;
    const el = surface.current;
    if (!el || at == null || (!track && !render)) {
      setStatus(undefined);
      return;
    }
    const ids = sequence(),
      owner = ids.next();
    let disposed = false,
      ready = false,
      busy = false,
      playing = false;
    let desired: boolean | undefined, bounds: number[] | undefined;
    let poll = 0,
      frame = 0;
    const release = () =>
      media("media_play", { owner, seq: ids.next(), close: true }).catch(
        () => {},
      );
    const failed = () => {
      if (disposed) return;
      ready = false;
      toggle.current = null;
      setStatus({ at, state: "error" });
      void release();
    };
    // At most one clock/layout request in flight. Coalesce drag, resize
    // and scroll events without dropping a pending pause.
    const sync = async () => {
      if (!ready || disposed || busy) return;
      clearTimeout(poll);
      busy = true;
      const seq = ids.next();
      const args = { owner, seq, playing: desired, bounds, close: false };
      desired = undefined;
      bounds = undefined;
      try {
        const v = await media("media_play", args);
        if (disposed) return;
        if (v.seq !== seq) return failed();
        playing = v.state === "playing";
        setStatus(v);
        busy = false;
        if (desired != null || bounds) void sync();
        else if (playing) poll = window.setTimeout(sync, 180);
      } catch {
        failed();
      }
    };
    let previous: number[] = [];
    const measure = () => {
      frame = 0;
      const box = placement(el);
      if (box.every((v, i) => previous[i] === v)) return;
      bounds = previous = box;
      if (!box[6]) desired = false;
      void sync();
    };
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(measure);
    };
    const resize = new ResizeObserver(schedule);
    for (let p: HTMLElement | null = el; p; p = p.parentElement)
      resize.observe(p);
    const modal = new MutationObserver(schedule);
    modal.observe(document.body, {
      subtree: true,
      attributes: true,
      attributeFilter: ["open", "inert", "hidden", "aria-modal"],
      childList: true,
    });
    document.addEventListener("scroll", schedule, true);
    window.addEventListener("resize", schedule);
    document.addEventListener("visibilitychange", measure);
    setStatus({ at, state: "loading" });
    // Wait for a short break in scrubbing before opening a decoder.
    const start = window.setTimeout(async () => {
      try {
        const v = await media("media_seek", {
          target: { track, render },
          at,
          seq: owner,
        });
        if (disposed) return void release();
        if (v.seq !== owner) return failed();
        ready = true;
        toggle.current = () => {
          const startPlaying = !(desired ?? playing);
          if (startPlaying) {
            bounds = previous = placement(el, true);
          }
          desired = startPlaying && !!previous[6];
          void sync();
        };
        previous = [];
        measure();
      } catch {
        failed();
      }
    }, 55);
    return () => {
      disposed = true;
      toggle.current = null;
      clearTimeout(start);
      clearTimeout(poll);
      cancelAnimationFrame(frame);
      modal.disconnect();
      resize.disconnect();
      document.removeEventListener("scroll", schedule, true);
      window.removeEventListener("resize", schedule);
      document.removeEventListener("visibilitychange", measure);
      if (ready) void release();
    };
  }, [selection, track, render, attempt]);
  return {
    surface,
    status,
    toggle: () => toggle.current?.(),
    retry: () => retry((n) => n + 1),
  };
}
