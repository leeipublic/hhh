/// <reference types="vite/client" />
// Places in the interface where another edition of the app adds its own
// parts. Each place is named after where it sits on screen. Without a part,
// every place renders exactly this edition's interface, and this edition
// supplies none: parts are looked up only when Vite runs with
// `--mode online`, from `./online/index.tsx`, which does not exist here.
// An edition with parts runs its dev server, build and browser tests in that
// mode; in any other mode they show this edition's interface.
import { createContext, useContext, type FC, type ReactNode } from "react";
import { t } from "./i18n.js";
import type { Icon } from "./Icons";
import { sceneError } from "./sceneError";
import type { Panel, View } from "./ProjectPanel";
import type { Journal, Project, Row, Session, Snapshot } from "./log";

/** Resolve the extension's text using the current language at render time. */
export type Text = () => string;

/** Sentences whose wording another edition may replace. */
export type CopyKey =
  | "header.storage"
  | "archive.summary"
  | "import.dates"
  | "import.original"
  | "inspection.excluded"
  | "recording.apps"
  | "preferences.privacy"
  | "sessionApps.delete"
  | "sessionApps.deleteFailed"
  | "journal.tools"
  | "album.fallback"
  | "album.delete";

/** Where the app frame shows a part. */
export type AppPlace = {
  data: Snapshot;
  journal: boolean;
  view: View;
  hideDrawer: () => void;
  /**
   * Brings the work area into view with this project selected, as choosing
   * it in the project list does. An unknown project changes nothing.
   */
  showProject: (projectId: string) => void;
};
export type RailEndPlace = AppPlace & {
  openSettings: (privacy?: boolean) => void;
};
/** The rows the work log shows, after any change by `workView`. */
export type WorkView = {
  project: Project;
  path: string;
  past: boolean;
  /** A static review starts at the top and remembers its own reading position. */
  reviewKey?: string;
};

export type JournalPlace = {
  panel: Panel;
  journal: Journal;
  project: Project;
  sessions: Session[];
  loaded?: number;
  error: boolean;
  stale: boolean;
  scenes: boolean;
  retry: () => void;
  limit: number;
  more: (limit: number) => void;
  log: (page?: "all" | "stats") => ReactNode;
};
export type DetailPlace = {
  panel: Panel;
  session?: Session;
  versions: Row[];
  finished: boolean;
  stale: boolean;
};
export type DetailParts = {
  /** Replaces the label and weight of the button that closes a result. */
  done?: { label: string; solid: boolean };
  /** Below the chart of a file. */
  file?: ReactNode;
  /** After the session's own actions. */
  actions?: ReactNode;
  /** Below the session summary line. */
  summary?: ReactNode;
  /** Below the session strip. */
  strip?: ReactNode;
};
export type JournalParts = {
  /** A view for a screen this edition does not have. */
  screen?: ReactNode;
  /** Between the state and the save count of a listed session. */
  sessionNote?: (session: Session) => ReactNode;
  detail?: (place: DetailPlace) => DetailParts;
};

export type WorkLogPlace = { project: Project; byId: Map<number, Row> };
export type WorkLogParts = {
  /** Status line of the activity overview. */
  status?: string;
  /** Under a saved row; never on a moved row. */
  note?: (row: Row) => ReactNode;
  /** Row actions, before export. */
  action?: (row: Row) => ReactNode;
  /** After all entries. */
  after?: ReactNode;
};

export type PreferencePage = {
  label: Text;
  icon: Parameters<typeof Icon>[0]["name"];
  Page: FC<{ data: Snapshot }>;
};

/** What failed in the scene album: loading it, or an action on it. */
export type SceneStep = "load" | "action";

/** A start or resume of recording the screen is about to send. */
export type StartRequest = {
  projectIds: readonly string[];
  kind: "start" | "resume";
};

export type Slots = {
  /**
   * Wraps the whole app, for example to provide `WorkAreaContext`. It sits
   * above the app frame and gets no snapshot; parts inside the frame read
   * it with `useSnapshot()`.
   */
  Root?: FC<{ children: ReactNode }>;
  /** First in the app frame. */
  AppTop?: FC<AppPlace>;
  /** In the app frame, after the recording banners and before the studio. */
  AppBody?: FC<AppPlace>;
  /** In the rail, below its header. */
  RailTop?: FC<AppPlace>;
  /** Last in the rail, in place of the settings button. */
  RailEnd?: FC<RailEndPlace>;
  /** A secondary action on a finished, versioned timelapse. */
  TimelapseAction?: FC<{
    panel: Panel;
    project: string;
    session: string;
    job: string;
    version: string;
  }>;
  /** In the project tabs, after Explore. */
  ProjectNav?: FC<{ panel: Panel }>;
  /** After issuance or in local report history. */
  ReportRecovery?: FC;
  ReportActions?: FC<{ projectId: string; reportId: string }>;
  /** Changes the rows the work log shows for a view. */
  workView?: (view: View, log: WorkView) => WorkView;
  /** Added screens that keep the scene album in view. */
  albumViews?: readonly string[];
  /** Added settings pages, before About, for the latest snapshot. */
  preferencePages?: (data: Snapshot) => readonly PreferencePage[] | undefined;
  useJournal?: (place: JournalPlace) => JournalParts;
  useWorkLog?: (place: WorkLogPlace) => WorkLogParts;
  useCopy?: () => Partial<Record<CopyKey, string | Text>>;
  /**
   * More scene error codes and their text, for the latest snapshot and the
   * step that failed. Codes this edition knows keep their own text.
   */
  sceneErrors?: (
    data: Snapshot,
    step: SceneStep,
  ) => Readonly<Record<string, Text>> | undefined;
  /**
   * Asked before every start or resume the screens send. It goes ahead only
   * if this resolves to `true`; without it, it goes ahead at once.
   */
  beforeStart?: (request: StartRequest) => Promise<boolean>;
  /** Invalidates drafts if the identity changes while choosing a window. */
  recordingContext?: (
    snapshot: Snapshot,
  ) => { generation: number; valid: boolean } | undefined;
  /** After a project's name in the project list and in the title. */
  projectBadge?: (projectId: string) => ReactNode;
};

// Only `--mode online` keeps this lookup; in any other mode Vite replaces the
// mode with a constant and drops it, so no chunk is emitted for it.
const editions: Record<string, () => Promise<{ slots: Slots }>> =
  import.meta.env.MODE === "online"
    ? import.meta.glob<{ slots: Slots }>("./online/index.tsx")
    : {};
export async function loadSlots(): Promise<Slots> {
  const load = Object.values(editions)[0];
  return load ? (await load()).slots : {};
}

export const SlotsContext = createContext<Slots>({});
export const useSlots = () => useContext(SlotsContext);

/** The latest snapshot inside the app frame; absent outside it. */
export const SnapshotContext = createContext<Snapshot | undefined>(undefined);
export const useSnapshot = () => useContext(SnapshotContext);

/**
 * Whether the work area is in view, how to bring it back, and the page name
 * for the window title. The app translates the name, so it follows the
 * language.
 */
export type WorkArea = { shown: boolean; show: () => void; title?: Text };
const keep = () => {};
export const WorkAreaContext = createContext<WorkArea>({
  shown: true,
  show: keep,
});
export const useWorkArea = () => useContext(WorkAreaContext);

const none = () => undefined;
/** Text for a sentence another edition may reword; this edition's by default. */
export function useText() {
  const words = (useSlots().useCopy ?? none)();
  return (key: CopyKey) => {
    const text = words?.[key];
    if (typeof text === "string") return text;
    return text ? text() : t(`slot.${key}`);
  };
}
/**
 * Text for a failed step of the scene album, with the codes a part adds for
 * the latest snapshot; `undefined` for an unknown code. Outside the app frame
 * there is no snapshot and no part is asked.
 */
export function useSceneError() {
  const added = useSlots().sceneErrors;
  const data = useSnapshot();
  return (error: unknown, step: SceneStep) =>
    sceneError(error, data && added?.(data, step));
}
const noJournal = (): JournalParts => ({});
export const useJournalParts = (place: JournalPlace) =>
  (useSlots().useJournal ?? noJournal)(place);
const noWorkLog = (): WorkLogParts => ({});
export const useWorkLogParts = (place: WorkLogPlace) =>
  (useSlots().useWorkLog ?? noWorkLog)(place);
