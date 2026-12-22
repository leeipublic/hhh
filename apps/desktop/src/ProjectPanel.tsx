import { tr } from "./i18n.js";
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { trackEdits } from "./dirty";
import type { Session } from "./log";
import { Icon } from "./Icons";
import { useSlots } from "./slots";

/**
 * Screens another edition adds, by declaration merging: each property is a
 * view with its own `screen` name. None here.
 */
export interface AddedViews {}
const local = [
  "record",
  "sessions",
  "files",
  "stats",
  "scenes",
  "result",
  "file",
];
export type View =
  | AddedViews[keyof AddedViews]
  | { screen: "record" | "sessions" | "files" | "stats" | "scenes" }
  | {
      screen: "result";
      session: string;
      finished?: boolean;
      timelapse?: boolean;
    }
  | { screen: "file"; file: number };
/** Whether a view is one of the added screens. */
export const added = (view: View) => !local.includes(view.screen);

type Entry = { view: View; scroll: number; focus?: string };
const home: View = { screen: "record" };
export type Panel = ReturnType<typeof usePanel>;

export function usePanel(
  project: string | undefined,
  main: RefObject<HTMLElement | null>,
) {
  const [history, set] = useState<{ project?: string; entries: Entry[] }>({
    entries: [],
  });
  const entries = history.project === project ? history.entries : [];
  const view = entries.at(-1)?.view ?? home;
  const restore = useRef<Entry | null>(null);
  const moving = useRef(false);
  const hasDraft = useRef(false);
  useEffect(() => trackEdits(() => hasDraft.current), []);
  function leaveProject() {
    return (
      !hasDraft.current ||
      window.confirm(
        tr(
          "다른 프로젝트를 열면 편집 중인 작품 이야기 초안이 사라져요. 계속할까요?",
          "Switching projects will discard your current story draft. Continue?",
        ),
      )
    );
  }
  function move(next: View, replace = false, id = project) {
    const current = entries.at(-1);
    const last = {
      view,
      scroll: main.current?.scrollTop ?? 0,
      focus:
        document.activeElement instanceof HTMLElement
          ? document.activeElement.dataset.returnKey
          : undefined,
    };
    const previous = replace
      ? []
      : [...(current ? entries.slice(0, -1) : []), last];
    restore.current = null;
    moving.current = true;
    set({ project: id, entries: [...previous, { view: next, scroll: 0 }] });
  }
  function back() {
    restore.current = entries.at(-2) ?? null;
    moving.current = true;
    set({ project, entries: entries.slice(0, -1) });
  }
  useLayoutEffect(() => {
    if (!moving.current || !main.current) return;
    moving.current = false;
    const prev = restore.current;
    main.current.scrollTop = prev?.scroll ?? 0;
    const target =
      (prev?.focus &&
        main.current.querySelector<HTMLElement>(
          '[data-return-key="' + CSS.escape(prev.focus) + '"]',
        )) ||
      main.current.querySelector<HTMLElement>("h1");
    target?.focus({ preventScroll: true });
  }, [history, project, main]);
  return {
    view,
    move,
    back,
    leaveProject,
    hasDraft,
    previous: entries.at(-2)?.view,
    returnKey: entries.at(-1)?.focus,
  };
}

export function ProjectNav({
  panel,
  live,
  time,
}: {
  panel: Panel;
  live?: Session;
  time?: string;
}) {
  const { view, move } = panel;
  const record = view.screen === "record";
  const { ProjectNav: More } = useSlots();
  return (
    <nav
      className="projectNav"
      aria-label={tr("프로젝트 화면", "Project views")}
    >
      <button
        aria-current={record ? "page" : undefined}
        onClick={() => move(home, true)}
      >
        <Icon name="play" />
        {tr("기록", "Record")}
      </button>
      <button
        aria-current={!record && !added(view) ? "page" : undefined}
        onClick={() => move({ screen: "sessions" }, true)}
      >
        <Icon name="history" />
        {tr("탐색", "Explore")}
      </button>
      {More && <More panel={panel} />}
      {live && !record && (
        <button
          className="returnLive"
          onClick={() => move(home, true)}
          aria-label={tr("기록으로 돌아가기", "Back to recording")}
        >
          <i className="dot" />
          {live.state === "running"
            ? tr("기록 중", "Recording")
            : live.state === "auto"
              ? tr("자동 일시정지", "Auto-pause")
              : tr("일시정지", "Pause")}{" "}
          · {time}
          <Icon name="arrow" />
        </button>
      )}
    </nav>
  );
}
