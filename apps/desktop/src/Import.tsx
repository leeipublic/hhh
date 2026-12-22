import { t, displayDate, locale } from "./i18n.js";
import {
  useLayoutEffect,
  useMemo,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon } from "./Icons";
import { acceptsWorkDay } from "./workDay.js";
import { useText } from "./slots";
import {
  currentPath,
  pastPaths,
  summary,
  liveVersion,
  type Project,
  type Row,
  type Counts,
  type ImportStatus as Status,
} from "./log";
import s from "./work.module.css";
import ui from "./import.module.css";

type Report = Status["report"];
type Action =
  | { kind: "start" | "pick"; exclusions: string[] }
  | { kind: "status" | "stop" }
  | {
      kind: "date";
      later: number;
      day: string | null;
      day_source?: "file" | "embedded";
      revision: number;
    }
  | {
      kind: "insert";
      later: number;
      earlier: number;
      revision: number;
      middle_revision: number;
    }
  | { kind: "link"; later: number; earlier: number; revision: number }
  | { kind: "live_link"; later: number; earlier: number }
  | { kind: "live_separate" | "live_restore"; later: number }
  | { kind: "separate" | "undo_history"; later: number; revision: number };

function send(project: string, action: Action) {
  return invoke<Status>("import_history", { input: { project, ...action } });
}
const errors: () => Record<string, string> = () => ({
  invalid_link: t("import.selectTwoDifferentVersionsOfTheSame"),
  cycle: t("import.versionsAlreadyLinkedCheckTheEarlierLink"),
  missing_basis: t("import.noComparisonDataImportTheOriginalAgain"),
  incomplete: t("import.someFoldersOrFilesCouldNotBe"),
  invalid_date: t("import.enterAValidWorkDateOnOr"),
  not_imported: t("import.onlyImportedRecordsCanBeEdited"),
  unknown_record: t("import.recordNotFoundCheckTheListAgain"),
  limited: t("import.fileExceedsTheComparisonLimit"),
  root_changed: t("import.theFolderChangedRestoreTheOriginalFolder"),
  scope: t("import.checkExclusionsAndFolderPermissions"),
  outside_scope: t("import.enterPathsInsideTheProjectFolderOnly"),
  busy: t("import.importingPastWorkTryAgainWhenFinished"),
  pause_required: t("import.stopLiveRecordingBeforeAddingExclusions"),
  full: t("import.freeUpStorageAndRestart"),
  stale: t("import.recordingStatusChangedResumeTheImport"),
  storage: t("import.checkWritePermissionsAndFreeSpace"),
});
const message = (e: unknown) =>
  errors()[String(e)] ?? t("import.couldNotCompleteTheOperationTryAgain");
const reasons: () => Record<string, string> = () => ({
  mismatch: t("import.extensionMismatch"),
  damaged: t("import.damagedDocument"),
  unsupported: t("import.unsupportedFormat"),
  encrypted: t("import.encryptedDocument"),
  limited: t("import.analysisLimitExceeded"),
  unstable: t("import.saving"),
  locked: t("import.lockedFile"),
  outside_scope: t("import.outsideFolder"),
  unavailable: t("import.inaccessible"),
  read: t("import.readFailed"),
  tracking: t("import.recordingLive"),
});
type ModalProps = {
  heading?: string;
  title: string;
  close: () => void;
  children: ReactNode;
};
function Modal({ heading, title, close, children }: ModalProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  return (
    <dialog
      ref={dialog}
      className={
        title === t("import.importPastWork") ? "deskDialog" : s.preview
      }
      aria-labelledby="import-title"
      onCancel={(event) => {
        if (event.currentTarget === event.target) close();
      }}
    >
      <header className="spread">
        <h2 id="import-title">{heading ?? title}</h2>
        <button aria-label={t("import.close")} onClick={close}>
          <Icon name="close" />
        </button>
      </header>
      {children}
    </dialog>
  );
}

function BatchProgress({
  report: r,
  running,
  stopped,
  failed,
  single,
}: {
  report: Report;
  running: boolean;
  stopped: boolean;
  failed: boolean;
  single: boolean;
}) {
  const rechecking = r.rechecking ?? 0;
  const remaining = Math.max(0, r.total - r.processed);
  const title = running
    ? rechecking && remaining === 0
      ? t("import.recheckingExistingFiles")
      : t("import.importing")
    : stopped
      ? t("import.stopped")
      : failed
        ? t("import.importInterrupted")
        : t("import.importComplete");
  return (
    <div className={s.sample}>
      <strong aria-live="polite">
        {single ? t("import.singleFile") : stopped ? t("import.folder") : ""}
        {title} · {r.processed} / {r.total}
      </strong>
      {(running || stopped) && !single && (
        <p className={s.notice}>
          {t("import.pending")} {remaining}
          {t("import.toRecheck")} {rechecking}
          {t("affix.records")}
        </p>
      )}
      {running && (
        <progress
          className={ui.progress}
          aria-label={t("import.filesCheckedThisRun")}
          aria-valuetext={t(
            "import.processedrecheckingCheckedRecheckingToRecheck",
            {
              processedrechecking: String(
                Math.max(0, r.processed - rechecking),
              ),
              rechecking: String(rechecking),
            },
          )}
          value={Math.max(0, r.processed - rechecking)}
          max={r.total || 1}
        />
      )}
      <p>
        {t("import.added")} {r.new_versions}
        {t("import.duplicates")} {r.duplicates}
        {t("import.failed")} {r.failed}
        {t("affix.records")}
      </p>
      {(r.undated > 0 || r.conflicts > 0) && (
        <small>
          {t("import.dateUnknownAtImport")} {r.undated}
          {t("affix.records")}
          {r.conflicts > 0 &&
            t("import.dateMismatch") + r.conflicts + t("affix.records")}
        </small>
      )}
      {Object.keys(r.reasons).length > 0 && (
        <details>
          <summary>{t("import.processingDetails")}</summary>
          {Object.entries(r.reasons).map(([key, n]) => (
            <p key={key}>
              {reasons()[key] ?? t("import.other")} {n}
              {t("affix.records")}
            </p>
          ))}
        </details>
      )}
    </div>
  );
}

export function emptyReason(c?: Counts | null) {
  if (!c) return t("import.noFilesToImportCheckFormatsAnd");
  if (c.excludedFolders || c.excluded)
    return c.unsupported
      ? t("import.allRemainingFilesHaveUnsupportedFormats")
      : t("import.everythingWasExcludedExcludedFoldersWereNot");
  return c.unsupported
    ? t("import.noFilesToImportUnsupportedFormatsFound") +
        c.checked.toLocaleString(locale()) +
        t("import.files2")
    : t("import.noRegularFilesToCheckInThis");
}
export function importResult(status: Status) {
  const r = status.report;
  if (status.error) return message(status.error);
  if (status.enumerating)
    return (
      t("import.checkingFiles") +
      (r.counts?.checked ?? 0).toLocaleString(locale()) +
      t("import.checked")
    );
  if (status.running)
    return (
      t("import.importing2") +
      r.processed +
      " / " +
      r.total +
      t("import.processed")
    );
  if (status.stopped || (!status.single_file && status.resumable))
    return t("import.importStoppedRecordsAlreadyAddedAreKept");
  if (!r.total) return emptyReason(r.counts);
  if (r.failed)
    return (
      r.new_versions +
      t("import.added2") +
      r.failed +
      t("import.failedReviewProcessingDetails")
    );
  if (!r.new_versions) return t("import.allFilesWereAlreadyImportedNoNew");
  return (
    t("import.newRecordsAdded") +
    r.new_versions +
    t("affix.added") +
    (r.duplicates
      ? t("import.alreadyImportedAndSkipped") +
        r.duplicates +
        t("affix.skipped")
      : "")
  );
}
export function Formats() {
  const ref = useRef<HTMLDialogElement>(null);
  return (
    <>
      <button className="link" onClick={() => ref.current?.showModal()}>
        {t("import.viewSupportedFormats")}
      </button>
      <dialog
        className="deskDialog"
        ref={ref}
        aria-label={t("import.supportedFileFormats")}
      >
        <div className="spread">
          <h2>{t("import.supportedFileFormats")}</h2>
          <button
            aria-label={t("import.close")}
            onClick={() => ref.current?.close()}
          >
            <Icon name="close" />
          </button>
        </div>
        <p>{t("import.artPSDKRAAICLIP")}</p>
        <p>{t("import.documentsHWPXDOCXXLSXPPTX")}</p>
        <p>{t("import.designAnd3DDWGBLEND")}</p>
        <p>{t("import.videoAudioAndGamesPRPROJRPPTSCN")}</p>
        <p>{t("import.filesMustOpenSuccessfullyToBeRecorded")}</p>
        <button className="solid" onClick={() => ref.current?.close()}>
          {t("import.ok")}
        </button>
      </dialog>
    </>
  );
}
export function Survey({ counts: c }: { counts: Counts }) {
  return (
    <p>
      {t("import.regularFiles")} {c.checked.toLocaleString(locale())}
      {t("import.checkedEligible")} {c.candidates}
      {t("import.unsupported")} {c.unsupported}
      {t("import.excludedFiles")} {c.excluded}
      {t("import.excludedFolders")} {c.excludedFolders}
      {t("affix.items")}
    </p>
  );
}
type Props = {
  counts?: Counts | null;
  checked?: number;
  onRefresh: () => void;
  pause: () => void;
  choose?: () => void;
  project: Project;
  excluded: string;
  change: (v: string) => void;
  close: () => void;
  view: () => void;
};
export function Import({
  project,
  excluded,
  change,
  close,
  view,
  counts,
  checked,
  onRefresh,
  pause,
  choose,
}: Props) {
  const [status, report] = useState<Status>();
  const [started, start] = useState(false);
  const [confirm, approve] = useState<"pick" | "start">();
  const checking = project.scopeRevision !== undefined && counts === undefined;
  function submit(kind: "pick" | "start") {
    if (excluded.trim() && confirm !== kind) {
      approve(kind);
      return;
    }
    approve(undefined);

    void run({ kind, exclusions: excluded.split("\n").filter(Boolean) });
  }
  const [error, fail] = useState("");
  const [busy, block] = useState(false);
  const generation = useRef(0);
  async function run(action: Action) {
    const current = ++generation.current;
    if (action.kind !== "status") block(true);
    fail("");
    try {
      const next = await send(project.id, action);
      if (current !== generation.current) return;
      if (action.kind === "start" || (action.kind === "pick" && next.running)) {
        change("");
        start(true);
      }
      report(next);
      if (next.error) fail(message(next.error));
    } catch (e) {
      if (current === generation.current) fail(message(e));
    } finally {
      if (current === generation.current) block(false);
    }
  }
  useEffect(() => {
    void run({ kind: "status" });
    return () => {
      generation.current++;
    };
  }, []);
  useEffect(() => {
    if (!status?.running || busy || error) return;
    const t = setTimeout(() => void run({ kind: "status" }), 500);
    return () => clearTimeout(t);
  }, [status, busy, error]);
  const single = !!status?.single_file;
  const running = !!status?.running;
  // Folder progress is independent of the last single-file result. A
  // committed manifest may still require verification after its final item.
  const resume = status?.resumable ? status.resume_report : undefined;
  const r =
    status?.report && !single && !running && resume
      ? {
          ...status.report,
          rechecking: resume.rechecking ?? status.report.rechecking,
        }
      : status?.report;
  const stopped =
    !running &&
    (status?.resumable ?? !!(r && (r.processed < r.total || r.rechecking)));
  const show =
    status &&
    r &&
    (running ||
      started ||
      stopped ||
      r.total > 0 ||
      !!r.counts ||
      !!status.stopped);
  return (
    <Modal
      title={t("import.importPastWork")}
      heading={
        project.scopeRevision === undefined || project.tracking
          ? undefined
          : running
            ? status?.enumerating
              ? t("import.checkingFilesToImport")
              : t("import.importing")
            : checking
              ? t("import.checkingFiles2")
              : counts === null
                ? t("import.checkFolder")
                : !counts?.candidates
                  ? t("import.noFilesToImport")
                  : show
                    ? t("import.importPastWork")
                    : t("import.fileCheckComplete")
      }
      close={close}
    >
      <p className={ui.location}>
        <Icon name="folder" />
        {project.name} {t("import.includingSubfolders")}
      </p>
      {project.scopeRevision !== undefined && !running && !project.tracking && (
        <div>
          {checking ? (
            <p role="status">
              {checked
                ? t("import.soFar") +
                  checked.toLocaleString(locale()) +
                  t("import.checkedContinuesWhenYouCloseThisWindow")
                : t("import.checkingFiles3")}
            </p>
          ) : counts ? (
            <>
              {!!counts.candidates && (
                <p>
                  {t("import.total")} {counts.checked.toLocaleString(locale())}
                  {t("import.eligible")}{" "}
                  {counts.candidates.toLocaleString(locale())}
                  {t("import.filesAlreadyImportedWillBeSkipped")}
                </p>
              )}
              <details>
                <summary>{t("import.checkedFilesAndExclusions")}</summary>
                <Survey counts={counts} />
                <small>{t("import.analysisStaysOnThisDeviceLockedOr")}</small>
              </details>
              {!counts?.candidates && (
                <>
                  <p className="warn">
                    {emptyReason(counts).replace(
                      t("import.noFilesToImport2"),
                      "",
                    )}
                  </p>
                  <Formats />
                  {choose && (
                    <button
                      className="border"
                      onClick={() => {
                        close();
                        choose();
                      }}
                    >
                      {t("import.chooseAnotherFolder")}
                    </button>
                  )}
                </>
              )}
            </>
          ) : (
            <p>
              {counts === null
                ? t("import.couldNotCheckTheEntireFolderCheck")
                : t("import.checkingFiles3")}
            </p>
          )}
          <button
            disabled={busy || checking}
            className="link"
            onClick={onRefresh}
          >
            {t("import.recheckFiles")}
          </button>
        </div>
      )}
      {project.tracking && (
        <>
          <p>{t("import.pauseLiveRecordingToImportANew")}</p>
          <button className="border" onClick={pause}>
            {t("import.pauseRecording")}
          </button>
        </>
      )}
      {!running && !project.tracking && (
        <details className={ui.exclude} open={!!excluded}>
          <summary>{t("import.addExclusions")}</summary>
          <textarea
            aria-label={t("import.pathsToExclude")}
            rows={2}
            value={excluded}
            onChange={(e) => {
              approve(undefined);

              change(e.target.value);
            }}
            disabled={busy}
            placeholder={t("import.examplePersonalDocumentDocx")}
          />
          <p className={s.notice}>
            {t("import.enterOnePathPerLineExclusionsBecome")}
          </p>
        </details>
      )}
      {running && (
        <p className={s.notice}>
          {t("import.importContinuesIfYouCloseThisWindow")}
        </p>
      )}
      {status?.enumerating && (
        <p role="status">
          {t("import.checkingFilesToImport2")}{" "}
          {r?.counts &&
            t("import.tolocalestringlocaleCheckedSoFar", {
              toLocaleStringlocale: String(
                r.counts.checked.toLocaleString(locale()),
              ),
            })}
          {r &&
            r.total > 0 &&
            t("import.previousProgressProcessedTotal", {
              processed: String(r.processed),
              total: String(r.total),
            })}
        </p>
      )}
      {show && !status.enumerating && !running && !error && (
        <div className={r.failed || !r.total ? "warn" : "notice"} role="status">
          {importResult(status)}
          {r.finished_at && (
            <small>
              {new Date(r.finished_at).toLocaleString(locale())}{" "}
              {t("import.checked2")}
            </small>
          )}
          {r.counts && <Survey counts={r.counts} />}
        </div>
      )}
      {show && !status.enumerating && (r.total > 0 || running || stopped) && (
        <BatchProgress
          report={r}
          running={running}
          stopped={single ? !running && r.processed < r.total : stopped}
          failed={!!status.error}
          single={single}
        />
      )}
      {single && resume && (
        <BatchProgress
          report={resume}
          running={false}
          stopped={true}
          failed={false}
          single={false}
        />
      )}
      {stopped && (
        <p className={s.notice}>
          {t("import.resumingRechecksExistingFilesAddingExclusionsRebuilds")}
        </p>
      )}
      {error && <p role="alert">{error}</p>}
      {confirm && (
        <p className="warn" role="alert">
          {t("import.exclusions")} {excluded.split("\n").filter(Boolean).length}
          {t("import.arePermanentPressAgainToContinue")}
        </p>
      )}
      <div className="actions">
        {running ? (
          <button
            disabled={busy}
            className={s.secondary}
            onClick={() => run({ kind: "stop" })}
          >
            {project.scopeRevision === undefined
              ? t("import.stop")
              : t("import.stopImport")}
          </button>
        ) : (
          status &&
          !project.tracking &&
          (stopped ||
            project.scopeRevision === undefined ||
            !!counts?.candidates) && (
            <button
              disabled={
                busy ||
                checking ||
                (!stopped &&
                  project.scopeRevision !== undefined &&
                  !counts?.candidates)
              }
              className="solid"
              onClick={() => submit("start")}
            >
              {confirm === "start"
                ? t("import.excludeAndImport")
                : stopped
                  ? t("import.resumeFolderImport")
                  : project.scopeRevision !== undefined
                    ? t("import.files", { count: counts?.candidates ?? 0 })
                    : !show || single
                      ? t("import.importEntireFolder")
                      : t("import.importFolderAgain")}
            </button>
          )
        )}
        {!running && !project.tracking && status && (
          <button
            className="border"
            disabled={busy}
            onClick={() => submit("pick")}
          >
            {confirm === "pick"
              ? t("import.excludeAndChooseFile")
              : t("import.chooseOneFile")}
          </button>
        )}
        {error && (
          <button disabled={busy} onClick={() => run({ kind: "status" })}>
            {t("import.recheckStatus")}
          </button>
        )}
        {show && !running && r.total > 0 && (
          <button disabled={busy} className="border" onClick={view}>
            {t("import.viewWorkLog")}
          </button>
        )}
      </div>
    </Modal>
  );
}

function label(row: Row) {
  const { observation: o, observed_at } = row.record;
  const when = o.date
    ? t("import.workDate") + o.date
    : observed_at
      ? t("import.observed") + observed_at.replace("T", " ").slice(0, 16)
      : t("import.unknownDate");
  return row.relative + " · " + when;
}

// A valid predecessor chain ends at an independent row. Resolve each edge
// once even for a long history. Import order is not the version order.
function predecessors(rows: Row[], row: Row) {
  const format = row.record.observation.format;
  if (!format) return [];
  const index = new Map(rows.map((r) => [r.id, r]));
  const viable = new Map<number, boolean>([[row.id, false]]);
  return rows.filter((item) => {
    const path: number[] = [];
    let id: number | undefined | null = item.id;
    while (id != null && !viable.has(id)) {
      const node: Row | undefined = index.get(id);
      viable.set(id, false); // Encountering it again on this walk means a cycle.
      if (
        !node ||
        !Number.isSafeInteger(id) ||
        id <= 0 ||
        node.record.observation.format !== format ||
        (node.record.observation.source !== "historical_import" &&
          !liveVersion(node))
      )
        break;
      path.push(id);
      id = node.earlier ?? node.previous;
    }
    const valid = id == null || viable.get(id) === true;
    for (const seen of path) viable.set(seen, valid);
    return valid;
  });
}

function evidenceTime(stamp?: string | null) {
  if (!stamp) return null;
  // Present the editor's own offset; no device timezone conversion. Legacy
  // day-only evidence must never acquire an invented midnight or offset.
  const parts =
    /^\d{4}-\d{2}-\d{2}[Tt](\d{2}:\d{2}:\d{2}(?:\.\d+)?)([Zz]|[+-]\d{2}:\d{2})$/.exec(
      stamp,
    );
  if (!parts) return null;
  const offset = parts[2];
  if (offset === "-00:00")
    return (
      <small>
        {parts[1]} {t("import.originalTimeZoneUnknown")}
      </small>
    );
  return (
    <small>
      {parts[1]} UTC
      {offset === "Z" || offset === "z" || offset === "+00:00" ? "" : offset}
    </small>
  );
}

const provenance = () =>
  ({
    embedded: t("import.documentModified"),
    file: t("import.fileModified"),
    manual: t("import.enteredManually"),
  }) as const;
type Source = keyof ReturnType<typeof provenance>;

// QA-only protocol. No shipped host advertises this capability.
type Suggestion = {
  experimental: boolean;
  candidate_position: number | null;
  ids: number[];
  reason: string;
};
function suggestedRow(reply: Suggestion, options: Row[]) {
  if (
    reply?.experimental !== true ||
    reply.reason !== "consecutive_labels_and_separate_edits" ||
    !Array.isArray(reply.ids) ||
    reply.ids.length < 2 ||
    reply.ids.length > 32 ||
    new Set(reply.ids).size !== reply.ids.length
  )
    return;
  const n = reply.candidate_position;
  if (n === null || !Number.isSafeInteger(n) || n < 1 || n > reply.ids.length)
    return;
  const eligible = new Map(
    options
      .filter((r) => r.record.observation.source === "historical_import")
      .map((r) => [r.id, r]),
  );
  if (!reply.ids.every((id) => eligible.has(id))) return;
  return eligible.get(reply.ids[n - 1]);
}

function Proposal({
  row,
  project,
  options,
  review,
}: {
  row: Row;
  project: Project;
  options: Row[];
  review: (row?: Row) => void;
}) {
  const [result, setResult] = useState<{
    rows: Row[];
    pending: boolean;
    candidate?: Row;
  }>();
  async function request() {
    const rows = project.rows;
    setResult({ rows, pending: true });
    let candidate: Row | undefined;
    try {
      const reply = await invoke<Suggestion>("import_history", {
        input: { kind: "suggest", project: project.id, later: row.id },
      });
      candidate = suggestedRow(reply, options);
    } catch {
      // An unavailable experiment never blocks manual editing.
    }
    setResult((active) =>
      active?.rows === rows ? { rows, pending: false, candidate } : active,
    );
  }
  if (!result || result.rows !== project.rows)
    return (
      <button className={s.secondary} onClick={request}>
        {t("import.reviewEarlierVersionSuggestion")}
      </button>
    );
  if (result.pending)
    return <p role="status">{t("import.checkingForEarlierVersions")}</p>;
  const choice = result.candidate;
  return (
    <section
      className={s.sample}
      aria-label={t("import.experimentalVersionSuggestion")}
    >
      {choice ? (
        <>
          <p>
            {t("import.possibleEarlierVersion")} {label(choice)}{" "}
            {t("import.record")} {choice.id}
          </p>
          <p>{t("import.consecutiveVersionNumbersAndEditsToDifferent")}</p>
          <button
            className={s.secondary}
            onClick={() => {
              setResult(undefined);
              review();
            }}
          >
            {t("import.ignore")}
          </button>
          <button className={s.secondary} onClick={() => review(choice)}>
            {t("import.reviewCandidate")}
          </button>
        </>
      ) : (
        <p role="status">{t("import.deferSuggestion")}</p>
      )}
    </section>
  );
}

export function EditImport({
  experimentalSuggestions,
  row,
  project,
  close,
}: {
  experimentalSuggestions?: boolean;
  row: Row;
  project: Project;
  close: () => void;
}) {
  const wording = useText();
  const observation = row.record.observation;
  const marks = observation.revision_marks;
  const [revision] = useState(row.history_revision ?? 0);
  const stale = revision !== (row.history_revision ?? 0);
  const [day, assign] = useState(observation.date ?? "");
  const [source, setSource] = useState<Source | null>(
    row.evidence?.assigned_source ?? null,
  );
  const changed =
    day !== (observation.date ?? "") ||
    (!!day && source !== (row.evidence?.assigned_source ?? null));
  function choose(value: string, origin: Source) {
    assign(value);
    setSource(value ? origin : null);
  }
  // edit_history rejects a candidate dated after the analysis date.
  const usable = (candidate: string) =>
    acceptsWorkDay(candidate, row.record.analyzed_at);
  const laterThanAnalysis = (candidate: string) =>
    !usable(candidate) && (
      <small>{t("import.afterTheLocalAnalysisDateCannotBe")}</small>
    );
  const picker = useRef<HTMLSelectElement>(null);
  const [choice, select] = useState<string | { rows: Row[]; id: number }>("");
  const canSuggest =
    experimentalSuggestions === true &&
    !stale &&
    !changed &&
    row.earlier == null &&
    (observation.format === "docx" || observation.format === "hwpx");
  const previous =
    typeof choice === "string"
      ? choice
      : canSuggest && choice.rows === project.rows
        ? String(choice.id)
        : "";
  useLayoutEffect(() => {
    if (typeof choice !== "string" && !previous) select("");
  }, [choice, previous]);
  const [busy, block] = useState(false);
  const [error, fail] = useState("");
  const evidence = row.evidence;
  const earlier = project.rows.find((item) => item.id === row.earlier);
  const options = useMemo(
    () => predecessors(project.rows, row),
    [project.rows, row],
  );
  const selected = options.find((item) => String(item.id) === previous);
  const [insertChoice, setInsertChoice] = useState("");
  const intermediates = useMemo(() => {
    if (!earlier) return [];
    const index = new Map(options.map((item) => [item.id, item]));
    const ancestors = new Set<number>();
    let cursor: Row | undefined = earlier;
    while (cursor && !ancestors.has(cursor.id)) {
      ancestors.add(cursor.id);
      const parent: number | null | undefined =
        cursor.earlier ?? cursor.previous;
      cursor = parent == null ? undefined : index.get(parent);
    }
    return options.filter(
      (item) =>
        item.record.observation.source === "historical_import" &&
        item.earlier == null &&
        !ancestors.has(item.id),
    );
  }, [earlier, options]);
  const choiceKey = (item: Row) => item.id + "/" + (item.history_revision ?? 0);
  const candidate = intermediates.find(
    (item) => choiceKey(item) === insertChoice,
  );
  async function apply(action: Action) {
    if (busy || stale) return;
    block(true);
    fail("");
    try {
      // A successful edit returns the last batch report, including any past scan errors.
      await send(project.id, action);
      close();
    } catch (e) {
      fail(
        e === "stale"
          ? t("import.anotherEditWasSavedCloseAndCheck")
          : message(e),
      );
    } finally {
      block(false);
    }
  }
  return (
    <Modal title={t("import.editImportedRecord")} close={close}>
      <div>
        <p className={ui.location}>
          <Icon name="doc" />
          {row.relative}
        </p>
        {marks && (marks.insertions > 0 || marks.deletions > 0) && (
          <p className={s.notice}>
            {t("import.trackedChangesInDocumentInsertions")} {marks.insertions}
            {t("import.deletions")} {marks.deletions}
            {t("affix.records")}
          </p>
        )}
        {row.record.analyzed_at && (
          <p className={s.notice}>
            {t("import.localAnalysisDate")}{" "}
            {displayDate(row.record.analyzed_at.slice(0, 10))}{" "}
            {t("import.separateFromWorkDate")}
          </p>
        )}
      </div>
      {evidence && (evidence.embedded_day || evidence.file_day) && (
        <div className={s.sample}>
          <small>
            {evidence.conflict
              ? t("import.theDatesDifferLeaveBlankIfThe")
              : t("import.possibleWorkDate")}
          </small>
          {evidence.embedded_day && (
            <button
              className={ui.choice}
              disabled={busy || stale || !usable(evidence.embedded_day)}
              aria-pressed={
                source === "embedded" && day === evidence.embedded_day
              }
              onClick={() => choose(evidence.embedded_day!, "embedded")}
            >
              <span>
                {t("import.documentModified")} {evidence.embedded_day}
              </span>
              {evidenceTime(evidence.embedded_stamp)}
              {laterThanAnalysis(evidence.embedded_day)}
            </button>
          )}
          {evidence.file_day && (
            <button
              className={ui.choice}
              disabled={busy || stale || !usable(evidence.file_day)}
              aria-pressed={source === "file" && day === evidence.file_day}
              onClick={() => choose(evidence.file_day!, "file")}
            >
              <span>
                {t("import.fileModified")} {evidence.file_day}
              </span>
              {evidenceTime(evidence.file_stamp)}
              {laterThanAnalysis(evidence.file_day)}
            </button>
          )}
        </div>
      )}
      <label>
        {t("import.workDate2")}
        <input
          className={ui.day}
          type="date"
          disabled={busy || stale}
          value={day}
          max={row.record.analyzed_at?.slice(0, 10)}
          onChange={(e) => choose(e.target.value, "manual")}
        />
      </label>
      {stale && (
        <p role="alert">{t("import.anotherEditWasSavedCloseAndCheck")}</p>
      )}
      <p className={s.notice}>
        {day
          ? source
            ? t("import.workDateSource") + provenance()[source]
            : t("import.previousDateSourceUnknown")
          : t("import.unknownDate")}
      </p>
      <button
        className={s.primary}
        disabled={busy || stale || !changed}
        onClick={() =>
          apply({
            kind: "date",
            later: row.id,
            day: day || null,
            revision,
            ...(day && (source === "file" || source === "embedded")
              ? { day_source: source }
              : {}),
          })
        }
      >
        {!day && observation.date
          ? t("import.clearWorkDate")
          : t("import.saveWorkDate")}
      </button>
      {row.earlier != null ? (
        <>
          <p className={s.notice}>
            {t("import.earlierVersion")}{" "}
            {earlier
              ? label(earlier) + t("import.record2") + earlier.id
              : t("import.unavailable")}
          </p>
          <button
            className={s.secondary}
            disabled={busy || changed || stale}
            onClick={() => apply({ kind: "separate", later: row.id, revision })}
          >
            {t("import.unlink")}
          </button>
          {earlier && intermediates.length > 0 && (
            <details>
              <summary>{t("import.insertIntermediateVersion")}</summary>
              <label>
                {t("import.intermediateVersion")}
                <select
                  value={candidate ? insertChoice : ""}
                  disabled={busy || changed || stale}
                  onChange={(e) => setInsertChoice(e.target.value)}
                >
                  <option value="">
                    {t("import.chooseImportedRecordToLink")}
                  </option>
                  {intermediates.map((item) => (
                    <option key={item.id} value={choiceKey(item)}>
                      {label(item)} {t("import.record")} {item.id}
                    </option>
                  ))}
                </select>
              </label>
              {candidate && (
                <p className={s.notice}>
                  {t("import.record3")} {earlier.id} {t("import.record4")}{" "}
                  {candidate.id} {t("import.record4")} {row.id}
                </p>
              )}
              <button
                disabled={!candidate || busy || changed || stale}
                onClick={() =>
                  candidate &&
                  apply({
                    kind: "insert",
                    later: row.id,
                    earlier: candidate.id,
                    revision,
                    middle_revision: candidate.history_revision ?? 0,
                  })
                }
              >
                {t("import.saveBothLinks")}
              </button>
            </details>
          )}
        </>
      ) : (
        options.length > 0 && (
          <>
            {canSuggest && !previous && !busy && (
              <Proposal
                row={row}
                project={project}
                options={options}
                review={(item) => {
                  if (item) select({ rows: project.rows, id: item.id });
                  picker.current?.focus();
                }}
              />
            )}
            <label>
              {t("import.earlierVersion2")}
              <select
                ref={picker}
                value={previous}
                disabled={busy || changed || stale}
                onChange={(e) => select(e.target.value)}
              >
                <option value="">
                  {t("import.chooseAnEarlierVersionOfThisWork")}
                </option>
                {options.map((item) => (
                  <option key={item.id} value={item.id}>
                    {label(item)} {t("import.record")} {item.id}
                  </option>
                ))}
              </select>
            </label>
            {selected && (
              <p className={s.notice}>
                {label(selected)} {t("import.record")} {selected.id} ·{" "}
                {summary(selected)}
              </p>
            )}
            <button
              className={s.secondary}
              disabled={busy || !selected || changed || stale}
              onClick={() =>
                selected &&
                apply({
                  kind: "link",
                  revision,
                  earlier: selected.id,
                  later: row.id,
                })
              }
            >
              {t("import.linkEarlierVersion")}
            </button>
          </>
        )
      )}
      {row.earlier == null && !options.length && (
        <p className={s.notice}>
          {t("import.noEarlierVersionsAvailableToLink")}
        </p>
      )}
      {row.can_undo && (
        <button
          className={s.secondary}
          disabled={busy || changed || stale}
          onClick={() =>
            apply({ kind: "undo_history", revision, later: row.id })
          }
        >
          {row.paired_undo
            ? t("import.undoBothLinks")
            : t("import.undoLastEdit")}
        </button>
      )}
      <p className={s.notice}>{wording("import.dates")}</p>
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}

export function EditLive({
  row,
  view,
  navigate,
  project,
  close,
}: {
  row: Row;
  view?: () => void;
  navigate: (path: string, past: boolean) => void;
  project: Project;
  close: () => void;
}) {
  const wording = useText();
  const prior = pastPaths(row);
  const [choice, select] = useState("");
  const [busy, block] = useState(false);
  const [error, fail] = useState("");
  const options = project.rows
    .filter(
      (item) =>
        liveVersion(item) &&
        item.id < row.id &&
        item.record.observation.format === row.record.observation.format,
    )
    .sort((a, b) => b.id - a.id);
  const previous = options.find((item) => item.id === row.previous);
  const selected = options.find((item) => String(item.id) === choice);
  async function apply(action: Action) {
    if (busy) return;
    block(true);
    fail("");
    try {
      await send(project.id, action);
      close();
    } catch (e) {
      fail(
        e === "stale"
          ? t("import.historyChangedCloseAndCheckAgain")
          : message(e),
      );
    } finally {
      block(false);
    }
  }
  return (
    <Modal title={t("import.correctHistory")} close={close}>
      <div className={s.sample}>
        {prior.length ? (
          <>
            <button
              className={s.pathLink}
              disabled={busy}
              onClick={() => navigate(currentPath(row), false)}
            >
              {t("import.currentLocation")} {currentPath(row)}
            </button>
            {prior.map((name) => (
              <button
                className={s.pathLink}
                key={name}
                disabled={busy}
                onClick={() => navigate(name, true)}
              >
                {t("import.previousLocation")} {name}
              </button>
            ))}
          </>
        ) : (
          <p>
            {t("import.currentLocation")} {currentPath(row)}
          </p>
        )}
        <p>
          {t("import.atSave")} {label(row)} · {summary(row)}
        </p>
        <p>
          {row.previous == null
            ? t("import.noEarlierVersionLinked")
            : previous
              ? t("import.earlierVersion3") + label(previous)
              : t("import.earlierVersionUnavailable")}
        </p>
      </div>
      <WorkLinks key={project.id + ":" + row.id} row={row} project={project} />
      <p className={s.notice}>{wording("import.original")}</p>
      {view && (
        <button className={s.secondary} disabled={busy} onClick={view}>
          {t("import.viewLinkedFileHistory")}
        </button>
      )}
      {row.previous != null && (
        <button
          disabled={busy}
          className={s.secondary}
          onClick={() => apply({ kind: "live_separate", later: row.id })}
        >
          {t("import.unlink")}
        </button>
      )}
      {options.some((item) => item.id !== row.previous) && (
        <>
          <p className={s.notice}>
            {t("import.reviewLinkEarlierRecordsOfTheSame")}
          </p>
          <label>
            {t("import.chooseEarlierVersion")}
            <select
              disabled={busy}
              value={choice}
              onChange={(e) => select(e.target.value)}
            >
              <option value="">
                {t("import.chooseEarlierSaveOfTheSameFormat")}
              </option>
              {options
                .filter((item) => item.id !== row.previous)
                .map((item) => (
                  <option key={item.id} value={item.id}>
                    {label(item)} {t("import.record")} {item.id}
                  </option>
                ))}
            </select>
          </label>
          {selected && (
            <p className={s.notice}>
              {label(selected)} {t("import.record")} {selected.id} ·{" "}
              {summary(selected)}
            </p>
          )}
          <button
            className={s.primary}
            disabled={busy || !selected || selected.id === row.previous}
            onClick={() =>
              selected &&
              apply({ kind: "live_link", later: row.id, earlier: selected.id })
            }
          >
            {t("import.linkEarlierVersion")}
          </button>
          <button disabled={busy} onClick={close}>
            {t("import.deferForNow")}
          </button>
        </>
      )}
      {row.correction && (
        <button
          disabled={busy}
          className={s.secondary}
          onClick={() => apply({ kind: "live_restore", later: row.id })}
        >
          {t("import.revert")}
        </button>
      )}
      {!row.correction && row.previous == null && !options.length && (
        <p className={s.notice}>{t("import.noEarlierSaveOfThisFormatIs")}</p>
      )}
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}

function WorkLinks({ row, project }: { row: Row; project: Project }) {
  const labels = {
    variant_of: t("import.originalForThisVariant"),
    export_of: t("import.sourceOfThisExport"),
    uses: t("import.referenceFile"),
  };
  type Edge = { kind: keyof typeof labels; target: number };
  const [links, setLinks] = useState<Edge[]>([]);
  const [busy, block] = useState(false);
  const [error, fail] = useState("");
  const [kind, setKind] = useState("");
  const [opened, expand] = useState(false);
  const [target, select] = useState("");
  const other = (item: Row) =>
    liveVersion(item) && currentPath(item) !== currentPath(row);
  if (!project.rows.some(other)) return null;
  const candidates = opened ? project.rows.filter(other) : [];
  const paths = new Map(candidates.map((item) => [item.id, currentPath(item)]));
  const linked = new Set(links.map((l) => paths.get(l.target)));
  const choices = Array.from(
    new Map(candidates.map((item) => [currentPath(item), item.id])),
  ).filter(([path]) => !linked.has(path));
  async function update(action: string, id?: number) {
    if (busy) return;
    block(true);
    fail("");
    try {
      setLinks(
        await invoke<Edge[]>("recording_links", {
          projectId: project.id,
          rowId: row.id,
          action,
          target: id ?? null,
        }),
      );
      select("");
    } catch (e) {
      fail(
        e === "cycle"
          ? t("import.thisWouldCreateALoop")
          : t("import.checkTheFilesAndRetry"),
      );
    } finally {
      block(false);
    }
  }
  return (
    <details
      onToggle={(e) => {
        expand(e.currentTarget.open);
        if (e.currentTarget.open) void update("list");
      }}
    >
      <summary>{t("import.relatedFiles")}</summary>
      {opened && (
        <div className={s.sample}>
          {links.map(
            (l) =>
              paths.has(l.target) && (
                <div key={l.target}>
                  {labels[l.kind]} · {paths.get(l.target)}
                  <button
                    className={s.secondary}
                    disabled={busy}
                    onClick={() => void update("unlink", l.target)}
                  >
                    {t("import.unlinkFile")}
                  </button>
                </div>
              ),
          )}
          {!!choices.length && (
            <>
              <select
                style={{ width: "100%" }}
                aria-label={t("import.relationship")}
                value={kind}
                onChange={(e) => setKind(e.target.value)}
                disabled={busy}
              >
                <option value="">{t("import.chooseRelationship")}</option>
                {Object.entries(labels).map(([v, label]) => (
                  <option key={v} value={v}>
                    {label}
                  </option>
                ))}
              </select>
              <select
                style={{ width: "100%" }}
                aria-label={t("import.otherFile")}
                value={target}
                onChange={(e) => select(e.target.value)}
                disabled={busy}
              >
                <option value="">{t("import.chooseFile")}</option>
                {choices.map(([path, id]) => (
                  <option key={id} value={id}>
                    {path}
                  </option>
                ))}
              </select>
              <button
                className={s.primary}
                disabled={
                  busy ||
                  !kind ||
                  !choices.some(([, id]) => String(id) === target)
                }
                onClick={() => void update(kind, Number(target))}
              >
                {t("import.link")}
              </button>
            </>
          )}
          {error && <p role="alert">{error}</p>}
        </div>
      )}
    </details>
  );
}
