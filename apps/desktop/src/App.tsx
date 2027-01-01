import { t as localize } from "./i18n.js";
import { FolderConflict, type Conflict } from "./FolderConflict";
import { useBatch, OtherFiles, occupiedPeer } from "./RecordingIndex";
import { fileIssues, indexGuidance, message, messages } from "./errorText";
import { useAppLanguage, Language } from "./Language";
import { ProjectNav, usePanel } from "./ProjectPanel";
import { SessionControl, JournalView, elapsed } from "./Journal";
import { VerifyReport } from "./VerifyReport";
import { Preferences } from "./Preferences";

import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  currentPath,
  pastPaths,
  inLocation,
  under,
  merge,
  type Snapshot,
} from "./log";
import {
  decideStart,
  filesOnlyNotice,
  resumeChoice,
  unavailableReason,
} from "./recordingChoice";
import { AskApps, RecordingSettings, type Choice } from "./RecordingSettings";
import { SessionApps } from "./SessionApps";
import { useRecordingStart } from "./useRecordingStart";
import { WindowCapture } from "./WindowCapture";
import { Icon, FolderArt } from "./Icons";
import { Control, FileLog, useSurvey } from "./Recording";
import "./studio.css";
import "./history.css";
import "./journal.css";
import "./project.css";
import panel from "./storage.module.css";
import { HistoryStorage } from "./HistoryStorage";
import { Import } from "./Import";
import { ActivitySupport, RunningApps } from "./RunningApps";
import type { LocalAlbum } from "./activityRange";
import { SceneAlbum } from "./SceneAlbum";
import { Tree } from "./Tree";
import { useEditsFrozen } from "./dirty";
import { WorkLog, type ScrollPositions } from "./WorkLog";
import {
  SnapshotContext,
  useSlots,
  useText,
  useWorkArea,
  type AppPlace,
  type WorkView,
} from "./slots";
import s from "./work.module.css";
import "./recordTheme.css";

/** The app. A given snapshot shows at once, before the first state poll. */
export function App({ snapshot }: { snapshot?: Snapshot }) {
  const slots = useSlots();
  const area = useWorkArea();
  const wording = useText();
  useAppLanguage(area.title?.());
  const [ready, markReady] = useState(!!snapshot);
  const [data, set] = useState<Snapshot>(
    () => snapshot ?? { projects: [], apps: [], autostart: false },
  );
  const [positions] = useState<ScrollPositions>(() => new Map());
  const [active, select] = useState("");
  const [album, linkAlbum] = useState<LocalAlbum>();
  const [paths, filter] = useState<
    Record<
      string,
      { path: string; past: boolean; anchor?: number; jumpTo?: number }
    >
  >({});
  const [excluded, exclude] = useState<Record<string, string>>({});
  const [settings, show] = useState(false);
  const [privacy, privacyStart] = useState(false);
  const [scopePage, openScope] = useState(false);
  const [appsPage, openApps] = useState(false);
  const [importId, openImport] = useState("");
  const [drawer, toggle] = useState(false);
  const drawerButton = useRef<HTMLButtonElement>(null);
  const drawerClose = useRef<HTMLButtonElement>(null);
  const work = useRef<HTMLElement>(null);
  const trackingButton = useRef<HTMLButtonElement>(null);
  const focusAfterChoice = useRef<string | undefined>(undefined);
  function closeDrawer() {
    toggle(false);
    if (drawer) requestAnimationFrame(() => drawerButton.current?.focus());
  }
  const [restored, reconnect] = useState("");
  const [keychainChanged, setKeychainChanged] = useState(false);
  const [failure, fail] = useState<{ command: string; code: unknown }>();
  const error = !failure
    ? ""
    : failure.command === "reconnect_folder" && failure.code === "root_changed"
      ? localize("app.thisIsADifferentFolderSelectThe")
      : message(failure.code);
  const [busy, block] = useState(false);
  const current =
    data.projects.find((p) => p.id === active) ?? data.projects[0];
  const blockedBy = current && occupiedPeer(current, data.projects);
  const related =
    blockedBy ??
    data.projects.find((p) => current?.recordingPeers?.includes(p.id));
  const flow = usePanel(current?.id, work);
  const frozen = useEditsFrozen();
  const screen = flow.view.screen;
  const activeSession = current && data.journal?.active[current.id];
  const recordingScreen = !data.journal || screen === "record";
  // The folder chooser can remove its own trigger. Return focus to the
  // selected project's action once the refreshed snapshot has mounted.
  useLayoutEffect(() => {
    if (busy || !focusAfterChoice.current) return;
    if (focusAfterChoice.current === current?.id)
      trackingButton.current?.focus({ preventScroll: true });
    focusAfterChoice.current = undefined;
  }, [busy, current?.id]);
  const [command, setCommand] = useState<{ id?: string; name: string }>();
  const [browsing, reload] = useState(0);
  const [logTarget, jump] = useState("");
  const [folds, fold] = useState<Record<string, boolean>>({});
  const [fresh, heartbeat] = useState(true);
  const lastUpdate = useRef(Date.now());
  const detail = useRef<string | undefined>(undefined);
  const recording = data.appRecording;
  const live = current && recording?.live?.[current.id];
  const apps = !!current && !!recording?.active.includes(current.id);
  const expanded = current && (folds[current.id] ?? !!live);
  detail.current =
    area.shown && (expanded || (data.journal && apps))
      ? current?.id
      : undefined;
  const [offline, disconnect] = useState(false);
  const stale = offline || !fresh;
  const batch = useBatch(
    data,
    busy || stale,
    excluded,
    refresh,
    (ids) =>
      exclude((prev) => ({
        ...prev,
        ...Object.fromEntries(ids.map((id) => [id, ""])),
      })),
    (code) => fail(code ? { command: "recording_item", code } : undefined),
  );
  const { counts, checked } = useSurvey(
    current,
    current ? (excluded[current.id] ?? "") : "",
    browsing,
  );
  function viewLog() {
    if (data.journal) flow.move({ screen: "files" }, true);
    if (!current) return;
    filter((prev) => ({ ...prev, [current.id]: { path: "", past: false } }));
    openImport("");
    jump(current.id);
    requestAnimationFrame(() => jump(""));
  }
  const selection = current && paths[current.id];
  const path = selection?.path ?? "";
  // Keep a selected observation in sight when its path is reused by a copy.
  const anchor =
    selection?.anchor == null
      ? undefined
      : current?.rows.find((r) => r.id === selection.anchor);
  // A folder selection stays put when just one child moves. A selected
  // file follows its own past location, never a replacement with its name.
  const past = !!selection?.past
    ? !anchor ||
      inLocation(anchor, path, true) ||
      !under(currentPath(anchor), path)
    : !!(
        anchor &&
        !under(currentPath(anchor), path) &&
        inLocation(anchor, path, true) &&
        (pastPaths(anchor).includes(path) ||
          !current?.rows.some((row) => under(currentPath(row), path)))
      );
  const focusAfterNavigation = useRef(false);
  useLayoutEffect(() => {
    if (!focusAfterNavigation.current) return;
    focusAfterNavigation.current = false;
    if (current && selection?.jumpTo != null) {
      // Consume the explicit row jump once. A later project switch should
      // restore where the reader subsequently stopped.
      const id = current.id;
      filter((prev) =>
        prev[id] === selection
          ? { ...prev, [id]: { ...selection, jumpTo: undefined } }
          : prev,
      );
    }
    work.current
      ?.querySelector<HTMLElement>("[data-work-history]")
      ?.focus({ preventScroll: true });
  }, [selection]);
  const request = useRef(0);
  const commanding = useRef(false);
  const [launchIntent, setLaunchIntent] = useState<boolean>();

  async function refresh() {
    const token = ++request.current;
    const state = await invoke<Snapshot>("state", {
      detail: document.hidden ? undefined : detail.current,
    });
    if (token !== request.current) return;
    markReady(true);
    lastUpdate.current = Date.now();
    heartbeat(true);
    disconnect(false);
    set((prev) => ({
      ...state,
      projects: state.projects.map((p) => {
        const old = prev.projects.find((o) => o.id === p.id);
        return { ...p, ...merge(old ?? { rows: [], pending: 0 }, p) };
      }),
    }));
  }
  useEffect(() => {
    // A misplaced file must not replace the webview. The editor reads drops
    // only within its own target and never forwards a local path.
    const preventNavigation = (event: DragEvent) => event.preventDefault();
    window.addEventListener("dragover", preventNavigation);
    window.addEventListener("drop", preventNavigation);
    const wide = window.matchMedia("(min-width: 851px)");
    function onResize() {
      if (wide.matches) toggle(false);
    }
    wide.addEventListener("change", onResize);
    let stopped = false;
    let timer: number | undefined;
    async function poll() {
      if (!commanding.current) {
        const task = refresh();
        const token = request.current;
        try {
          await task;
        } catch {
          if (token === request.current) disconnect(true);
        }
      }
      if (!stopped) timer = window.setTimeout(poll, 650);
    }
    const monitor = window.setInterval(() => {
      // A stop can finish the saves still being analysed first.
      if (!commanding.current && Date.now() - lastUpdate.current > 3000)
        heartbeat(false);
    }, 500);
    void poll();
    return () => {
      clearInterval(monitor);
      stopped = true;
      request.current++;
      window.clearTimeout(timer);
      wide.removeEventListener("change", onResize);
      window.removeEventListener("dragover", preventNavigation);
      window.removeEventListener("drop", preventNavigation);
    };
  }, []);
  async function act(
    name: string,
    args?: Record<string, unknown>,
    importing = false,
    valid?: () => boolean,
  ) {
    if (commanding.current) return;
    const kind =
      name === "start_tracking"
        ? "start"
        : name === "work_action" && args?.kind === "resume"
          ? "resume"
          : undefined;
    // A prepared window already went through this gate. An expired standing
    // must be checked again. The host validates every request independently.
    const prepared = (args?.plan as { token?: string } | undefined)?.token;
    const before =
      kind &&
      !(prepared && slots.recordingContext?.(data)?.valid) &&
      slots.beforeStart;
    if (
      before &&
      (!(await before({ projectIds: [String(args?.id)], kind })) ||
        commanding.current)
    )
      return;
    if (valid && !valid()) return;
    commanding.current = true;
    request.current++;
    if (name === "set_autostart" && typeof args?.enabled === "boolean")
      setLaunchIntent(args.enabled);
    block(true);
    setCommand({ name, id: String(args?.id ?? args?.projectId ?? "") });
    fail(undefined);
    try {
      const selected = await invoke<unknown>(name, args);
      if (name === "authorize_keychain") setKeychainChanged(true);
      if (
        name === "work_action" &&
        args?.kind === "stop" &&
        typeof args.session === "string" &&
        typeof args.id === "string"
      )
        flow.move(
          { screen: "result", session: args.session, finished: true },
          true,
          args.id,
        );
      if (args?.plan && typeof args.id === "string" && kind) {
        area.show();
        flow.move({ screen: "record" }, true, args.id);
      }
      if (name === "start_tracking" && typeof args?.id === "string") {
        const id = args.id;
        if ((args.apps as Choice | undefined)?.enabled)
          fold((prev) => ({ ...prev, [id]: prev[id] ?? true }));
        reload((v) => v + 1);
        reconnect("");
        exclude((prev) => ({ ...prev, [id]: "" }));
        show(false);
      }
      if (name === "choose_folder" || name === "reconnect_folder") {
        if (selected && typeof selected === "object" && "kind" in selected)
          setConflict(selected as Conflict);
        if (typeof selected === "string") {
          area.show();
          select(selected);
          flow.move({ screen: "record" }, true, selected);
          if (name === "reconnect_folder") {
            reconnect(selected);
            filter((prev) => ({
              ...prev,
              [selected]: { path: "", past: false },
            }));
            show(false);
          }
          if (importing) openImport(selected);
          else if (name === "choose_folder")
            focusAfterChoice.current = selected;
        }
        toggle(false);
      }
      return true;
    } catch (e) {
      fail({ command: name, code: e });
    } finally {
      // A command can fail after changing host state (for example a pause preference).
      try {
        await refresh();
      } catch {
        disconnect(true);
      }
      setLaunchIntent(undefined);
      setCommand(undefined);
      commanding.current = false;
      block(false);
    }
  }
  const choose = async () => {
    if (flow.leaveProject()) await act("choose_folder");
  };
  const importButton = (
    <button
      className="border"
      disabled={busy}
      onClick={() => {
        if (!current) {
          void act("choose_folder", undefined, true);
          return;
        }
        toggle(false);
        show(false);
        openImport(current.id);
      }}
    >
      <Icon name="history" />
      {localize("app.importPastWork")}
    </button>
  );
  const [conflict, setConflict] = useState<Conflict>();
  const [asking, ask] = useState<{ id: string; revision?: number }>();
  const startMode = data.journal
    ? decideStart(recording)
    : recording
      ? decideStart(recording)
      : "filesOnly";

  const start = (apps?: Choice) =>
    current &&
    act("start_tracking", {
      id: current.id,
      exclusions: (excluded[current.id] ?? "").split("\n").filter(Boolean),
      ...(apps && { apps }),
    });
  const choices = useRecordingStart({
    data,
    p: current,
    excluded: excluded[current?.id] ?? "",
    busy: busy || stale || batch.busy || !!blockedBy,
    button: trackingButton,
    act,
    settings: () => {
      openApps(true);
      show(true);
    },
  });
  const action = current && (
    <button
      ref={trackingButton}
      className="solid"
      aria-describedby={
        "project-recording-scope" +
        (!current.tracking && filesOnlyNotice(recording)
          ? " project-app-recording"
          : "")
      }
      aria-disabled={
        busy ||
        batch.busy ||
        (!current.tracking && (!!blockedBy || startMode === "wait"))
      }
      onClick={() => {
        if (busy || batch.busy || (!current.tracking && blockedBy)) return;
        if (current.tracking) void act("pause_tracking", { id: current.id });
        else if (startMode === "ask")
          ask({ id: current.id, revision: current.scopeRevision });
        else if (startMode === "include")
          void start({ enabled: true, remember: false });
        else if (startMode === "filesOnly")
          void start(
            recording?.available
              ? { enabled: false, remember: false }
              : undefined,
          );
      }}
    >
      <Icon name={current.tracking ? "pause" : "play"} />
      {current.tracking
        ? localize("app.pauseRecording")
        : !data.journal && current.startedAt != null
          ? localize("app.restartRecording")
          : data.journal
            ? current.index?.state === "failed"
              ? localize("app.retryAndStartRecording")
              : localize("app.startRecording")
            : localize("app.startRecording2")}
    </button>
  );
  const fileIssue =
    !error && !offline && current?.error
      ? fileIssues()[current.error]
      : undefined;
  const problem =
    error ||
    (offline && localize("app.cannotConnectReopenHhh")) ||
    (current?.error && message(current.error)) ||
    (data.restoreFailed &&
      !data.keychain &&
      !keychainChanged &&
      messages().restore_failed);
  const setup = (
    <button
      className="gear"
      aria-label={localize("app.settings")}
      aria-expanded={settings}
      onClick={() => show(!settings)}
    >
      <Icon name="settings" />
    </button>
  );
  const renderLog = current
    ? (page?: "all" | "stats") => {
        const shown: WorkView = { project: current, path, past };
        const log = slots.workView?.(flow.view, shown) ?? shown;
        return (
          <WorkLog
            page={page}
            album={data.scenes ? album : undefined}
            experimentalSuggestions={
              !offline &&
              !current.error &&
              data.experimentalSuggestions === true
            }
            inspection={
              !offline && data.inspection === true && current.tracking
            }
            key={JSON.stringify([
              current.id,
              log.path,
              log.past,
              log.reviewKey,
            ])}
            {...log}
            positions={positions}
            jumpTo={selection?.jumpTo}
            navigate={(path, past, anchor) => {
              focusAfterNavigation.current = true;
              filter((prev) => ({
                ...prev,
                [current.id]: {
                  path,
                  past,
                  anchor,
                  jumpTo: anchor,
                },
              }));
            }}
            save={(rowId) => act("export_record", { id: current.id, rowId })}
          />
        );
      }
    : () => null;
  const journal = data.journal;
  const place: AppPlace = {
    data,
    journal: !!journal,
    view: flow.view,
    hideDrawer: () => toggle(false),
    showProject: (id) => {
      if (!data.projects.some((p) => p.id === id)) return;
      area.show();
      if (id !== current?.id && !flow.leaveProject()) return;
      toggle(false);
      select(id);
      if (journal) flow.move({ screen: "record" }, true, id);
    },
  };
  function openSettings(privacy = false) {
    privacyStart(privacy);
    if (journal) {
      show(true);
      return;
    }
    toggle(false);
    show(true);
    requestAnimationFrame(() => {
      const area = work.current?.querySelector<HTMLElement>(
        "[data-recording-settings]",
      );
      const target = privacy
        ? area?.querySelector<HTMLElement>(".privacy")
        : area;
      work.current?.scrollTo({ top: 0 });
      target?.focus({ preventScroll: true });
      target?.scrollIntoView({ block: "nearest" });
    });
  }
  const { AppTop, AppBody, RailTop, RailEnd } = slots;
  if (!ready && !offline)
    return (
      <div className="studio" role="status">
        <span className="logo" role="img" aria-label="hhh." />{" "}
        {localize("app.loadingRecords")}
      </div>
    );
  const frame = (
    <div className={"appRoot" + (journal ? " v3" : "")}>
      {AppTop && <AppTop {...place} />}
      {recording?.active
        .filter((id) => !area.shown || id !== current?.id)
        .map((id) => (
          <section
            key={id}
            className={s.appStatus}
            aria-label={localize("app.appRecordingStatus")}
          >
            {data.projects.find((p) => p.id === id)?.name}{" "}
            {localize("app.recordingApps")}
            <button
              disabled={busy}
              className={s.secondary}
              onClick={() => act("stop_session_apps", { projectId: id })}
            >
              {localize("app.stopAppRecording")}
            </button>
          </section>
        ))}
      {AppBody && <AppBody {...place} />}
      {(journal || area.shown) && (
        <div className="studio">
          {choices?.dialog}
          {journal && settings && (
            <Preferences
              appsPage={appsPage}
              edit={choices?.edit}
              scopePage={scopePage}
              {...{
                privacy,
                act,
                data,
                journal,
                busy,
                current,
                offline,
              }}
              error={error}
              close={() => {
                show(false);
                openScope(false);
                openApps(false);
              }}
              value={current ? (excluded[current.id] ?? "") : ""}
              onChange={(value) =>
                current && exclude({ ...excluded, [current.id]: value })
              }
            />
          )}
          <div className="layout">
            {
              <aside
                className={drawer ? "rail show" : "rail"}
                data-open={drawer}
                onKeyDown={(e) => {
                  if (drawer && e.key === "Escape") closeDrawer();
                }}
              >
                <div className="spread">
                  <span className="logo" role="img" aria-label="hhh." />
                  <button
                    aria-label={
                      current
                        ? localize("app.chooseFolder")
                        : localize("app.addProjectFolder")
                    }
                    title={localize(
                      "app.choosingAFolderBuildsAnEncryptedLocal",
                    )}
                    onClick={choose}
                  >
                    <Icon name="plus" />
                    {current
                      ? localize("app.chooseFolder")
                      : localize("app.addFolder")}
                  </button>
                  <button
                    ref={drawerClose}
                    aria-label={localize("app.closeFileList")}
                    className="mobile"
                    onClick={closeDrawer}
                  >
                    <Icon name="close" />
                  </button>
                </div>
                {RailTop && <RailTop {...place} />}
                <nav className="tree" aria-label={localize("app.projects")}>
                  <div className="projectHeading">
                    <h2>{localize("app.projects")}</h2>
                    {batch.tools}
                  </div>
                  {data.projects.map((p) => (
                    <Tree
                      tick={batch.checkbox(p)}
                      signal={batch.signal(p)}
                      state={batch.status(p)}
                      key={p.id}
                      refresh={browsing}
                      project={p}
                      active={p === current}
                      selected={path}
                      past={past}
                      onSelect={(v, old = false) => {
                        area.show();
                        if (p !== current && !flow.leaveProject()) return;
                        select(p.id);
                        if (journal)
                          flow.move(
                            { screen: v ? "files" : "record" },
                            true,
                            p.id,
                          );
                        if (v || p === current) {
                          const anchor = v
                            ? p.rows.find((r) => inLocation(r, v, old))?.id
                            : undefined;
                          filter((prev) => ({
                            ...prev,
                            [p.id]: { path: v, past: old, anchor },
                          }));
                        }
                        closeDrawer();
                      }}
                    />
                  ))}
                  {batch.footer}
                  {!current && (
                    <p className="appname">
                      {localize("app.noFolderSelected")}
                    </p>
                  )}
                </nav>
                {current && !journal && importButton}
                <RunningApps
                  collapsible={!!journal}
                  apps={data.apps}
                  recording={apps}
                  unsupported={unavailableReason(recording)}
                  offline={stale}
                />
                {(current || !area.shown) && <VerifyReport />}
                {RailEnd ? (
                  <RailEnd {...place} openSettings={openSettings} />
                ) : (
                  journal && (
                    <button
                      className="identity"
                      type="button"
                      onClick={() => show(true)}
                    >
                      <Icon name="settings" />
                      {localize("app.settings")}
                    </button>
                  )
                )}
              </aside>
            }
            {journal && !area.shown && (
              <button className="mobile backMenu" onClick={() => toggle(true)}>
                <Icon name="menu" />
                {localize("app.menu")}
              </button>
            )}
            <main ref={work} hidden={!area.shown} inert={drawer || frozen}>
              <header className="deskHeader">
                <div className="row">
                  <button
                    className="mobile"
                    aria-label={localize("app.fileList")}
                    ref={drawerButton}
                    onClick={() => {
                      toggle(true);
                      requestAnimationFrame(() => drawerClose.current?.focus());
                    }}
                  >
                    <Icon name="folder" />
                    {localize("app.fileList")}
                  </button>
                  {current ? (
                    <>
                      <h1
                        tabIndex={-1}
                        title={(screen === "files" && path) || current.name}
                      >
                        {current.name}
                        {(!journal || screen === "files") &&
                          path &&
                          " / " +
                            (past ? localize("app.previousLocation") : "") +
                            path.split("/").at(-1)}
                      </h1>
                      {slots.projectBadge?.(current.id)}
                      <span id="project-recording-scope" hidden>
                        {localize(
                          "app.recordsSavesAcrossTheProjectRegardlessOf",
                        )}
                      </span>
                      <span id="project-app-recording" hidden>
                        {filesOnlyNotice(recording)}
                      </span>
                    </>
                  ) : (
                    <h1>{localize("app.workLog")}</h1>
                  )}
                </div>
                <small className="row">
                  <Icon name="lock" />
                  {wording("header.storage")}
                </small>
                {!journal && setup}
              </header>
              <article className="deskBody">
                {" "}
                {journal && current && (
                  <ProjectNav
                    panel={flow}
                    live={activeSession}
                    time={activeSession && elapsed(activeSession)}
                  />
                )}
                {settings && !journal && (
                  <section
                    className={panel.settings + " legacy"}
                    tabIndex={-1}
                    data-recording-settings=""
                    aria-label={localize("app.recordingSettings")}
                  >
                    <Language />
                    <label className={s.setting}>
                      <input
                        type="checkbox"
                        disabled={busy}
                        checked={launchIntent ?? data.autostart}
                        onChange={(e) =>
                          act("set_autostart", { enabled: e.target.checked })
                        }
                      />
                      {localize("app.launchAtSignIn")}
                    </label>
                    <h2 tabIndex={-1} className="privacy">
                      {localize("app.privacyAndRecording")}
                    </h2>
                    {recording && (
                      <RecordingSettings
                        status={recording}
                        set={(mode) =>
                          act("set_app_recording_preference", { mode })
                        }
                      />
                    )}
                    <ActivitySupport
                      key={offline ? "offline" : "local"}
                      offline={offline}
                    />
                    {current && !offline && (
                      <HistoryStorage key={current.id} id={current.id} />
                    )}
                    {current && !current.tracking && (
                      <div className={s.exclusions}>
                        <label htmlFor="exclude">
                          {localize("app.addExclusions")}
                        </label>
                        <textarea
                          id="exclude"
                          rows={2}
                          value={excluded[current.id] ?? ""}
                          disabled={busy || !!current.index?.ticket}
                          onChange={(e) =>
                            exclude({
                              ...excluded,
                              [current.id]: e.target.value,
                            })
                          }
                          placeholder={localize(
                            "app.examplePersonalDocumentDocx",
                          )}
                          aria-describedby="scope-help"
                        />
                        <small id="scope-help">
                          {localize("app.enterOneProjectPathPerLineExclusions")}
                        </small>
                      </div>
                    )}
                  </section>
                )}
                {problem &&
                  !(
                    journal &&
                    recordingScreen &&
                    current?.index?.state === "failed" &&
                    // The project card already shows guidance for these.
                    (indexGuidance(current.error) !== undefined ||
                      current.error === "unavailable") &&
                    !error &&
                    !offline &&
                    !activeSession &&
                    !settings
                  ) && (
                    <div className={s.problem} role="alert">
                      {fileIssue ? (
                        <details key={fileIssue[0]}>
                          <summary>{fileIssue[0]}</summary>
                          <p>{fileIssue[1]}</p>
                        </details>
                      ) : (
                        problem
                      )}
                    </div>
                  )}
                {journal?.error && (
                  <div className="warn" role="alert">
                    {localize("app.couldNotSaveTheSessionCheckFree")}
                  </div>
                )}
                {related && recordingScreen && (
                  <small
                    role="status"
                    style={{
                      display: "block",
                      overflowWrap: "anywhere",
                      marginBlock: "8px",
                    }}
                  >
                    {blockedBy
                      ? localize("app.finishRecordingOrImportingInNameBefore", {
                          name: String(related.name),
                        })
                      : localize("app.thisFolderOverlapsWithNameHistoriesAre", {
                          name: String(related.name),
                        })}
                  </small>
                )}
                {journal && current && recordingScreen && (
                  <SessionControl
                    {...{ act, counts, busy, stale, apps }}
                    choices={choices}
                    resumeApps={
                      activeSession &&
                      (choices
                        ? undefined
                        : resumeChoice(recording, activeSession.apps))
                    }
                    appsAfterIndex={
                      startMode === "include" || startMode === "ask"
                    }
                    peerBusy={!!blockedBy}
                    p={current}
                    j={journal}
                    settings={() => {
                      openScope(true);
                      show(true);
                    }}
                    scope={
                      recording?.available
                        ? recording.mode === "ask"
                          ? localize("app.askWhenStarting")
                          : recording.mode === "always"
                            ? localize("app.on")
                            : localize("app.off")
                        : startMode === "wait"
                          ? localize("app.checkingSettings")
                          : recording?.mode === "never"
                            ? localize("app.off")
                            : localize("app.filesOnly") +
                              (unavailableReason(recording) ??
                                localize(
                                  "app.appRecordingIsNotSupportedInThis",
                                ))
                    }
                    scenes={
                      data.scenes
                        ? album?.project === current.id
                          ? album.enabled
                          : null
                        : undefined
                    }
                    panel={flow}
                    refresh={() => reload((v) => v + 1)}
                  >
                    {choices?.actions ?? action}
                  </SessionControl>
                )}
                {journal && current && recordingScreen && (
                  <div className="recordOptions">
                    <OtherFiles
                      choices={!!choices}
                      edit={choices?.edit}
                      key={"other-" + current.id + "-" + current.scopeRevision}
                      p={current}
                      active={activeSession}
                      checked={checked}
                      refresh={() => {
                        reload((v) => v + 1);
                        choices?.refresh();
                      }}
                    />
                    {(!choices ||
                      activeSession ||
                      data.media?.[current.id]) && (
                      <WindowCapture
                        choices={!!choices}
                        add={choices?.add}
                        key={"media-" + current.id}
                        p={current}
                        active={activeSession}
                        status={data.media?.[current.id]}
                      />
                    )}
                  </div>
                )}
                {!journal && current && (
                  <Control
                    project={current}
                    live={live}
                    apps={apps}
                    command={
                      command?.id === current.id ? command.name : undefined
                    }
                    stale={stale && command?.name !== "start_tracking"}
                    available={recording?.available}
                    checked={checked}
                    counts={counts}
                    onRefresh={() => reload((v) => v + 1)}
                    onImport={() => {
                      show(false);
                      openImport(current.id);
                    }}
                    onView={viewLog}
                    onStop={() =>
                      act("stop_session_apps", { projectId: current.id })
                    }
                    problem={current.error ?? undefined}
                  >
                    {action}
                  </Control>
                )}
                {!journal && current && path && (
                  <small className={panel.scopeHint}>
                    {current.tracking
                      ? localize("app.recordingProjectShowingSelectedLocation")
                      : localize("app.recordingMonitorsTheEntireProject")}
                  </small>
                )}
                {conflict && (
                  <FolderConflict
                    value={conflict}
                    refresh={refresh}
                    close={() => setConflict(undefined)}
                    open={(id) => {
                      setConflict(undefined);
                      select(id);
                      flow.move({ screen: "record" }, true, id);
                    }}
                    pick={() => {
                      setConflict(undefined);
                      void act("choose_folder");
                    }}
                  />
                )}
                {asking && (
                  <AskApps
                    trial={recording?.localTrial}
                    busy={busy}
                    choose={(choice) => {
                      ask(undefined);
                      trackingButton.current?.focus();
                      if (!choice) return;
                      // The answer was given for the mode and folder shown
                      // when asked. Say so instead of dropping it silently.
                      if (
                        asking.id === current?.id &&
                        asking.revision === current.scopeRevision &&
                        startMode === "ask"
                      )
                        void start(choice);
                      else
                        fail({
                          command: "start_tracking",
                          code: "consent_changed",
                        });
                    }}
                  />
                )}
                {current && recording?.blocked?.includes(current.id) && (
                  <p role="alert">
                    {localize("app.appRecordingCouldnTStartForThis")}
                  </p>
                )}
                {recording?.error && (
                  <p role="alert">
                    {localize(
                      "app.appRecordStorageUnavailableFileRecordingContinues",
                    )}
                  </p>
                )}
                {recordingScreen &&
                  current &&
                  recording &&
                  (!journal || !!live) && (
                    <SessionApps
                      key={`sessions:${current.id}`}
                      running={data.apps}
                      project={current.id}
                      live={live}
                      tracking={current.tracking}
                      stale={stale}
                      expanded={expanded}
                      onExpand={(value) =>
                        fold((prev) => ({ ...prev, [current.id]: value }))
                      }
                    />
                  )}
                {data.keychain && !offline ? (
                  <div className={s.recovery}>
                    <p id="keychain-info">
                      {localize("app.lockedKeychainItemsCount", {
                        count: String(data.keychain.count),
                      })}{" "}
                      {data.keychain.project
                        ? localize("app.theNextItemProtectsProjectHistory")
                        : localize("app.theNextItemProtectsAppData")}{" "}
                      {localize("app.checkTheRequestingAppInTheMacOS")}
                    </p>
                    <button
                      type="button"
                      aria-describedby="keychain-info"
                      disabled={busy}
                      onClick={() =>
                        act("authorize_keychain", {
                          ticket: data.keychain?.ticket,
                        })
                      }
                    >
                      {localize("app.allowOneKeychainItem")}
                    </button>
                  </div>
                ) : keychainChanged && !offline ? (
                  <p role="status" className={s.problem}>
                    {localize("app.keychainAccessVerifiedSaveYourWorkQuit")}
                  </p>
                ) : (
                  data.restoreFailed &&
                  !offline && (
                    <div className={s.recovery}>
                      <p id="reconnect-info">
                        {localize("app.onlyTheOriginalMovedFolderCanReconnect")}
                      </p>
                      <button
                        className={s.secondary}
                        aria-describedby="reconnect-info"
                        disabled={busy}
                        onClick={() => act("reconnect_folder")}
                      >
                        {localize("app.reconnectMovedFolder")}
                      </button>
                    </div>
                  )
                )}
                {current && restored === current.id && !current.tracking && (
                  <p className={s.problem} role="status">
                    {localize(
                      "app.historyBackedUpAndFolderReconnectedRecording",
                    )}
                  </p>
                )}
                {current ? (
                  journal ? (
                    <JournalView
                      panel={flow}
                      scenes={!!data.scenes}
                      importButton={importButton}
                      view={viewLog}
                      openImport={() => openImport(current.id)}
                      key={current.id}
                      p={current}
                      j={journal}
                      {...{ path, past, act, live, stale }}
                      showRows={logTarget === current.id}
                    >
                      {renderLog}
                    </JournalView>
                  ) : (
                    <FileLog
                      key={current.id}
                      project={current}
                      path={path}
                      past={past}
                      showRows={logTarget === current.id}
                    >
                      {renderLog}
                    </FileLog>
                  )
                ) : (
                  <section className="center firstProject">
                    <FolderArt />
                    <h1>{localize("app.whichFolderWouldYouLikeToTrack")}</h1>
                    <p>
                      {localize("app.chooseAProjectFolderThenStartRecording")}
                    </p>
                    <div className="actions">
                      <button
                        className="solid"
                        aria-disabled={busy}
                        onClick={choose}
                      >
                        <Icon name="folder" />
                        {data.recordingChoices
                          ? localize("recordStart.folder")
                          : localize("app.chooseFolder")}
                      </button>
                      {importButton}
                      <VerifyReport />
                    </div>
                  </section>
                )}
                {journal &&
                  current &&
                  recording &&
                  !live &&
                  screen === "sessions" && (
                    <details className="archive">
                      <summary>{wording("archive.summary")}</summary>
                      <SessionApps
                        running={data.apps}
                        project={current.id}
                        tracking={false}
                        stale={stale}
                        expanded={expanded}
                        onExpand={(value) =>
                          fold((prev) => ({ ...prev, [current.id]: value }))
                        }
                      />
                    </details>
                  )}
                {current && data.scenes && (
                  <div
                    hidden={
                      !!journal &&
                      screen !== "scenes" &&
                      !slots.albumViews?.includes(screen)
                    }
                  >
                    <SceneAlbum
                      choices={!!choices}
                      editChoices={choices?.edit}
                      panel={journal ? flow : undefined}
                      onLink={linkAlbum}
                      key={`album:${current.id}`}
                      id={current.id}
                      rows={current.rows.length}
                    />
                  </div>
                )}
                {current && current.id === importId && (
                  <Import
                    key={"import-" + importId}
                    project={current}
                    excluded={excluded[current.id] ?? ""}
                    change={(v) =>
                      exclude((prev) => ({ ...prev, [current.id]: v }))
                    }
                    close={() => openImport("")}
                    checked={checked}
                    counts={counts}
                    pause={() => {
                      openImport("");
                      void act("pause_tracking", { id: current.id });
                    }}
                    onRefresh={() => reload((v) => v + 1)}
                    choose={choose}
                    view={viewLog}
                  />
                )}
              </article>
            </main>
          </div>
        </div>
      )}
    </div>
  );
  return <SnapshotContext value={data}>{frame}</SnapshotContext>;
}
