import { FolderConflict, type Conflict } from "./FolderConflict";
import { useBatch, OtherFiles, occupiedPeer } from "./RecordingIndex";
import { tr } from "./i18n.js";
import { fileIssues, indexGuidance, message, messages } from "./errorText";
import { useAppLanguage, Language } from "./Language";
import { ProjectNav, usePanel } from "./ProjectPanel";
import { SessionControl, JournalView, elapsed } from "./Journal";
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
} from "./slots";
import s from "./work.module.css";
import "./recordTheme.css";

/** The app. A given snapshot shows at once, before the first state poll. */
export function App({ snapshot }: { snapshot?: Snapshot }) {
  const slots = useSlots();
  const area = useWorkArea();
  const wording = useText();
  useAppLanguage(area.title && tr(area.title[0], area.title[1]));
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
      ? tr(
          "원래 폴더가 아닙니다. 이동한 원본 폴더를 선택하세요.",
          "This is a different folder. Select the original folder you moved.",
        )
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
  ) {
    if (commanding.current) return;
    const kind =
      name === "start_tracking"
        ? "start"
        : name === "work_action" && args?.kind === "resume"
          ? "resume"
          : undefined;
    const before = kind && slots.beforeStart;
    if (
      before &&
      (!(await before({ projectIds: [String(args?.id)], kind })) ||
        commanding.current)
    )
      return;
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
      {tr("과거 작업 가져오기", "Import past work")}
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
        ? tr("작업 기록 일시 정지", "Pause recording")
        : !data.journal && current.startedAt != null
          ? tr("작업 기록 다시 시작", "Restart recording")
          : data.journal
            ? current.index?.state === "failed"
              ? tr("다시 확인하고 기록 시작", "Retry and start recording")
              : tr("기록 시작", "Start recording")
            : tr("작업 기록 시작", "Start recording")}
    </button>
  );
  const fileIssue =
    !error && !offline && current?.error
      ? fileIssues()[current.error]
      : undefined;
  const problem =
    error ||
    (offline &&
      tr(
        "앱에 연결할 수 없습니다. hhh를 다시 열어 주세요.",
        "Cannot connect. Reopen hhh.",
      )) ||
    (current?.error && message(current.error)) ||
    (data.restoreFailed &&
      !data.keychain &&
      !keychainChanged &&
      messages().restore_failed);
  const setup = (
    <button
      className="gear"
      aria-label={tr("설정", "Settings")}
      aria-expanded={settings}
      onClick={() => show(!settings)}
    >
      <Icon name="settings" />
    </button>
  );
  const renderLog = current
    ? (page?: "all" | "stats") => {
        const shown = { project: current, path, past };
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
            key={JSON.stringify([current.id, path, past])}
            past={log.past}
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
            project={log.project}
            path={log.path}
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
        tr('[aria-label="기록 설정"]', '[aria-label="Recording settings"]'),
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
        {tr("기록 불러오는 중…", "Loading records…")}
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
            aria-label={tr("실행 앱 기록 상태", "App recording status")}
          >
            {data.projects.find((p) => p.id === id)?.name}{" "}
            {tr("· 실행 앱 함께 기록 중", "· Recording apps")}
            <button
              disabled={busy}
              className={s.secondary}
              onClick={() => act("stop_session_apps", { projectId: id })}
            >
              {tr("앱 기록만 중단", "Stop app recording")}
            </button>
          </section>
        ))}
      {AppBody && <AppBody {...place} />}
      {(journal || area.shown) && (
        <div className="studio">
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
                        ? tr("폴더 선택", "Choose folder")
                        : tr("프로젝트 폴더 추가", "Add project folder")
                    }
                    title={tr(
                      "폴더를 선택하면 파일 이름과 크기를 이 기기에 암호화해 색인합니다. 기타 파일은 따로 켤 수 있습니다.",
                      "Choosing a folder builds an encrypted local index of names and sizes. Other files are opt-in.",
                    )}
                    onClick={choose}
                  >
                    <Icon name="plus" />
                    {current
                      ? tr("폴더 선택", "Choose folder")
                      : tr("폴더 추가", "Add folder")}
                  </button>
                  <button
                    ref={drawerClose}
                    aria-label={tr("파일 목록 닫기", "Close file list")}
                    className="mobile"
                    onClick={closeDrawer}
                  >
                    <Icon name="close" />
                  </button>
                </div>
                {RailTop && <RailTop {...place} />}
                {journal && settings && (
                  <Preferences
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
                    }}
                    value={current ? (excluded[current.id] ?? "") : ""}
                    onChange={(value) =>
                      current && exclude({ ...excluded, [current.id]: value })
                    }
                  />
                )}
                <nav className="tree" aria-label={tr("프로젝트", "Projects")}>
                  <div className="projectHeading">
                    <h2>{tr("프로젝트", "Projects")}</h2>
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
                      {tr("아직 선택한 폴더가 없어요.", "No folder selected.")}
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
                      {tr("설정", "Settings")}
                    </button>
                  )
                )}
              </aside>
            }
            {journal && !area.shown && (
              <button className="mobile backMenu" onClick={() => toggle(true)}>
                <Icon name="menu" />
                {tr("메뉴", "Menu")}
              </button>
            )}
            <main ref={work} hidden={!area.shown} inert={drawer || frozen}>
              <header className="deskHeader">
                <div className="row">
                  <button
                    className="mobile"
                    aria-label={tr("파일 목록", "File list")}
                    ref={drawerButton}
                    onClick={() => {
                      toggle(true);
                      requestAnimationFrame(() => drawerClose.current?.focus());
                    }}
                  >
                    <Icon name="folder" />
                    {tr("파일 목록", "File list")}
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
                            (past
                              ? tr("이전 위치 · ", "Previous location · ")
                              : "") +
                            path.split("/").at(-1)}
                      </h1>
                      {slots.projectBadge?.(current.id)}
                      <span id="project-recording-scope" hidden>
                        {tr(
                          "선택한 파일과 관계없이 프로젝트 전체의 저장을 기록합니다. 제외한 경로는 기록하지 않습니다.",
                          "Records saves across the project regardless of selected file. Excluded paths are skipped.",
                        )}
                      </span>
                      <span id="project-app-recording" hidden>
                        {filesOnlyNotice(recording)}
                      </span>
                    </>
                  ) : (
                    <h1>{tr("작업 기록", "Work log")}</h1>
                  )}
                </div>
                <small className="row">
                  <Icon name="lock" />
                  {wording(
                    "header.storage",
                    "이 기기에만 저장",
                    "Stored locally",
                  )}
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
                    aria-label={tr("기록 설정", "Recording settings")}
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
                      {tr("로그인할 때 실행", "Launch at sign-in")}
                    </label>
                    <h2 tabIndex={-1} className="privacy">
                      {tr("개인정보 및 기록", "Privacy and recording")}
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
                          {tr("제외 경로 추가", "Add exclusions")}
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
                          placeholder={tr(
                            "예시 폴더/개인 문서.docx",
                            "Example/Personal document.docx",
                          )}
                          aria-describedby="scope-help"
                        />
                        <small id="scope-help">
                          {tr(
                            "프로젝트 안의 경로를 한 줄에 하나씩 입력하세요. 시작을 누르면 제외 목록에 영구 추가됩니다. 시작 대기를 취소해도 유지됩니다.",
                            "Enter one project path per line. Exclusions become permanent when you press Start, even if you cancel the pending start.",
                          )}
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
                    {tr(
                      "세션 저장에 문제가 있어요. 저장 공간과 잠금 해제 상태를 확인하세요.",
                      "Could not save the session. Check free space and make sure storage is unlocked.",
                    )}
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
                      ? tr(
                          "‘" +
                            related.name +
                            "’에서 진행 중인 기록이나 가져오기를 마친 후 시작하세요.",
                          "Finish recording or importing in “" +
                            related.name +
                            "” before starting here.",
                        )
                      : tr(
                          "‘" +
                            related.name +
                            "’와 폴더가 겹쳐요. 기록은 별도로 보관하며 한 번에 한 프로젝트만 기록할 수 있어요.",
                          "This folder overlaps with “" +
                            related.name +
                            "”. Histories are separate. Record one project at a time.",
                        )}
                  </small>
                )}
                {journal && current && recordingScreen && (
                  <SessionControl
                    {...{ act, counts, busy, stale, apps }}
                    resumeApps={
                      activeSession &&
                      resumeChoice(recording, activeSession.apps)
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
                          ? tr("시작할 때 선택", "Ask when starting")
                          : recording.mode === "always"
                            ? tr("켜짐", "On")
                            : tr("꺼짐", "Off")
                        : startMode === "wait"
                          ? tr("설정 확인 중", "Checking settings")
                          : recording?.mode === "never"
                            ? tr("꺼짐", "Off")
                            : tr("파일만 기록 · ", "Files only · ") +
                              (unavailableReason(recording) ??
                                tr(
                                  "이 환경에서는 앱 기록을 지원하지 않아요.",
                                  "App recording is not supported in this environment.",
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
                    {action}
                  </SessionControl>
                )}
                {journal && current && recordingScreen && (
                  <div className="recordOptions">
                    <OtherFiles
                      key={"other-" + current.id + "-" + current.scopeRevision}
                      p={current}
                      active={activeSession}
                      checked={checked}
                      refresh={() => reload((v) => v + 1)}
                    />
                    <WindowCapture
                      key={"media-" + current.id}
                      p={current}
                      active={activeSession}
                      status={data.media?.[current.id]}
                    />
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
                      ? tr(
                          "프로젝트 전체 기록 중 · 선택한 위치만 표시",
                          "Recording project · Showing selected location",
                        )
                      : tr(
                          "기록을 시작하면 프로젝트 전체를 감시합니다.",
                          "Recording monitors the entire project.",
                        )}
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
                    {tr(
                      "이 프로젝트에서 앱 기록을 시작할 수 없어 파일만 기록 중이에요. 다음 기록을 시작할 때 다시 확인해요.",
                      "App recording couldn’t start for this project. Only files are being recorded. We’ll check again next session.",
                    )}
                  </p>
                )}
                {recording?.error && (
                  <p role="alert">
                    {tr(
                      "앱 기록 저장소를 확인할 수 없습니다. 파일 기록은 계속됩니다.",
                      "App record storage unavailable. File recording continues.",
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
                      {tr(
                        `키체인에서 ${data.keychain.count}개 항목이 잠겨 있어요.`,
                        `Locked Keychain items: ${data.keychain.count}.`,
                      )}{" "}
                      {data.keychain.project
                        ? tr(
                            "다음 항목은 프로젝트 기록용입니다.",
                            "The next item protects project history.",
                          )
                        : tr(
                            "다음 항목은 앱 데이터용입니다.",
                            "The next item protects app data.",
                          )}{" "}
                      {tr(
                        "macOS 창에서 요청한 앱이 맞는지 확인하세요. ‘항상 허용’을 선택하면 이 항목은 다음 실행 때 다시 묻지 않아요.",
                        "Check the requesting app in the macOS dialog. Always Allow remembers access to this item for future launches.",
                      )}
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
                      {tr(
                        "키체인 항목 1개 허용하기",
                        "Allow one Keychain item",
                      )}
                    </button>
                  </div>
                ) : keychainChanged && !offline ? (
                  <p role="status" className={s.problem}>
                    {tr(
                      "키체인 접근을 확인했어요. 작업을 저장하고 앱을 완전히 종료한 뒤 다시 열어 기존 기록을 불러오세요.",
                      "Keychain access verified. Save your work, quit the app and reopen it to restore your history.",
                    )}
                  </p>
                ) : (
                  data.restoreFailed &&
                  !offline && (
                    <div className={s.recovery}>
                      <p id="reconnect-info">
                        {tr(
                          "이동한 원본 폴더만 연결할 수 있습니다. 이력은 이 기기의 데이터베이스 폴더에 별도 복구 파일로 자동 백업되며 일시정지 상태로 연결됩니다. 작업 기록 시작을 눌러 주세요.",
                          "Only the original moved folder can reconnect. A recovery copy of the history is saved automatically in the local database folder. Recording stays paused until you start it.",
                        )}
                      </p>
                      <button
                        className={s.secondary}
                        aria-describedby="reconnect-info"
                        disabled={busy}
                        onClick={() => act("reconnect_folder")}
                      >
                        {tr("이동한 폴더 다시 연결", "Reconnect moved folder")}
                      </button>
                    </div>
                  )
                )}
                {current && restored === current.id && !current.tracking && (
                  <p className={s.problem} role="status">
                    {tr(
                      "이력을 백업하고 폴더를 다시 연결했습니다. 일시정지 상태입니다. 작업 기록 시작을 눌러 주세요.",
                      "History backed up and folder reconnected. Recording is paused. Start recording when ready.",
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
                    <h1>
                      {tr(
                        "어떤 폴더의 작업을 기록할까요?",
                        "Which folder would you like to track?",
                      )}
                    </h1>
                    <p>
                      {tr(
                        "작업 폴더를 선택한 뒤 기록을 시작하세요. 파일을 저장할 때마다 달라진 내용을 탐색에서 볼 수 있어요.",
                        "Choose a project folder, then start recording. Review changes in Explore each time you save.",
                      )}
                    </p>
                    <div className="actions">
                      <button
                        className="solid"
                        aria-disabled={busy}
                        onClick={choose}
                      >
                        <Icon name="folder" />
                        {tr("폴더 선택", "Choose folder")}
                      </button>
                      {importButton}
                    </div>
                  </section>
                )}
                {journal &&
                  current &&
                  recording &&
                  !live &&
                  screen === "sessions" && (
                    <details className="archive">
                      <summary>
                        {wording(
                          "archive.summary",
                          "앱 기록 보관함",
                          "App record archive",
                        )}
                      </summary>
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
