import { t as localize } from "./i18n.js";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { createRoot } from "react-dom/client";
import { useEffect, useState } from "react";
import { useLanguage } from "./Language";
import "./shell.css";

// Keep the OS scroll mechanics, hit area and page geometry. Only the thumb fades.
const timers = new WeakMap<Element, number>();
function active(el: Element) {
  if (!el.hasAttribute("data-scroll-surface"))
    el.setAttribute("data-scroll-surface", "");
  if (!el.hasAttribute("data-scrolling"))
    el.setAttribute("data-scrolling", "true");
  clearTimeout(timers.get(el));
  timers.set(
    el,
    window.setTimeout(() => el.removeAttribute("data-scrolling"), 800),
  );
}
document.addEventListener(
  "scroll",
  ({ target }) => {
    if (target instanceof Element) active(target);
    else if (target === document && document.scrollingElement)
      active(document.scrollingElement);
  },
  { capture: true, passive: true },
);

function control(action: string) {
  return invoke<boolean>("window_control", { action });
}
function WindowBar() {
  useLanguage();
  const [max, setMax] = useState(false);
  useEffect(() => {
    const resize = () => void control("state").then(setMax);
    resize();
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  const tools = [
    ["minimize", localize("shell.minimize"), "M2 8h12"],
    [
      "toggle",
      max ? localize("shell.restore") : localize("shell.maximize"),
      max ? "M5 5V2h9v9h-3 M2 5h9v9H2z" : "M2.5 2.5h11v11h-11z",
    ],
    ["close", localize("shell.close"), "M3 3l10 10M13 3L3 13"],
  ];
  return (
    <>
      <div
        className="drag-space"
        onMouseDown={(e) => {
          if (e.button === 0) void control(e.detail === 2 ? "toggle" : "drag");
        }}
        onContextMenu={(e) => {
          e.preventDefault();
          void control("menu");
        }}
      />
      {tools.map(([action, label, path]) => (
        <button
          key={action}
          type="button"
          title={label}
          aria-label={label}
          onClick={() => void control(action)}
        >
          <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
            <path d={path} fill="none" stroke="currentColor" />
          </svg>
        </button>
      ))}
    </>
  );
}
if (isTauri() && /Windows/.test(navigator.userAgent)) {
  void control("mount").then((alwaysVisible) => {
    if (alwaysVisible)
      document.documentElement.classList.add("system-scrollbars");
    const bar = document.createElement("div");
    bar.id = "window-bar";
    document.body.prepend(bar);
    createRoot(bar).render(<WindowBar />);
    document.documentElement.classList.add("integrated");
    window.addEventListener("keydown", (e) => {
      if (e.altKey && e.code === "Space") {
        e.preventDefault();
        void control("menu");
      }
    });
  });
}
