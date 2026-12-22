import { tr, quantity, displayDate, locale } from "./i18n.js";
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
  invalid_link: tr(
    "같은 작업의 서로 다른 버전을 고르세요.",
    "Select two different versions of the same work.",
  ),
  cycle: tr(
    "이미 연결된 버전입니다. 이전 연결을 확인하세요.",
    "Versions already linked. Check the earlier link.",
  ),
  missing_basis: tr(
    "비교 자료가 없습니다. 원본을 다시 가져오세요.",
    "No comparison data. Import the original again.",
  ),
  incomplete: tr(
    "일부 폴더나 파일을 읽지 못했습니다. 접근 권한을 확인하고 다시 시도하세요.",
    "Some folders or files could not be read. Check access and try again.",
  ),
  invalid_date: tr(
    "분석한 날까지의 유효한 작업일을 입력하세요.",
    "Enter a valid work date on or before the analysis date.",
  ),
  not_imported: tr(
    "가져온 기록만 편집할 수 있습니다.",
    "Only imported records can be edited.",
  ),
  unknown_record: tr(
    "기록을 찾지 못했습니다. 목록을 다시 확인하세요.",
    "Record not found. Check the list again.",
  ),
  limited: tr(
    "파일이 비교 한도를 초과했습니다.",
    "File exceeds the comparison limit.",
  ),
  root_changed: tr(
    "폴더가 바뀌었습니다. 원래 폴더를 복원하세요.",
    "The folder changed. Restore the original folder.",
  ),
  scope: tr(
    "제외 경로와 폴더 권한을 확인하세요.",
    "Check exclusions and folder permissions.",
  ),
  outside_scope: tr(
    "프로젝트 폴더 안의 경로만 입력하세요.",
    "Enter paths inside the project folder only.",
  ),
  busy: tr(
    "과거 작업을 가져오는 중입니다. 완료 후 다시 시도하세요.",
    "Importing past work. Try again when finished.",
  ),
  pause_required: tr(
    "제외 경로를 추가하려면 실시간 기록을 먼저 멈추세요.",
    "Stop live recording before adding exclusions.",
  ),
  full: tr(
    "저장 공간을 확보한 뒤 다시 시작하세요.",
    "Free up storage and restart.",
  ),
  stale: tr(
    "기록 상태가 바뀌었습니다. 이어서 가져오세요.",
    "Recording status changed. Resume the import.",
  ),
  storage: tr(
    "저장 위치의 권한과 여유 공간을 확인하세요.",
    "Check write permissions and free space.",
  ),
});
const message = (e: unknown) =>
  errors()[String(e)] ??
  tr(
    "작업을 완료하지 못했습니다. 다시 시도하세요.",
    "Could not complete the operation. Try again.",
  );
const reasons: () => Record<string, string> = () => ({
  mismatch: tr("확장자와 다른 형식", "Extension mismatch"),
  damaged: tr("손상된 문서", "Damaged document"),
  unsupported: tr("지원하지 않는 형식", "Unsupported format"),
  encrypted: tr("암호화된 문서", "Encrypted document"),
  limited: tr("분석 한도 초과", "Analysis limit exceeded"),
  unstable: tr("저장 중", "Saving"),
  locked: tr("잠긴 파일", "Locked file"),
  outside_scope: tr("폴더 범위 밖", "Outside folder"),
  unavailable: tr("접근할 수 없음", "Inaccessible"),
  read: tr("읽기 실패", "Read failed"),
  tracking: tr("실시간 기록 중", "Recording live"),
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
        title === tr("과거 작업 가져오기", "Import past work")
          ? "deskDialog"
          : s.preview
      }
      aria-labelledby="import-title"
      onCancel={(event) => {
        if (event.currentTarget === event.target) close();
      }}
    >
      <header className="spread">
        <h2 id="import-title">{heading ?? title}</h2>
        <button aria-label={tr("닫기", "Close")} onClick={close}>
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
      ? tr("기존 파일 재확인 중", "Rechecking existing files")
      : tr("가져오는 중", "Importing")
    : stopped
      ? tr("중지됨", "Stopped")
      : failed
        ? tr("가져오기 중단", "Import interrupted")
        : tr("가져오기 완료", "Import complete");
  return (
    <div className={s.sample}>
      <strong aria-live="polite">
        {single
          ? tr("파일 하나 · ", "Single file · ")
          : stopped
            ? tr("폴더 · ", "Folder · ")
            : ""}
        {title} · {r.processed} / {r.total}
      </strong>
      {(running || stopped) && !single && (
        <p className={s.notice}>
          {tr("미처리", "Pending")} {remaining}
          {tr("건 · 재확인 남음", " · To recheck")} {rechecking}
          {tr("건", "")}
        </p>
      )}
      {running && (
        <progress
          className={ui.progress}
          aria-label={tr("이번 실행에서 확인한 파일", "Files checked this run")}
          aria-valuetext={tr(
            `${Math.max(0, r.processed - rechecking)}개 확인, ${rechecking}개 재확인 예정`,
            `${Math.max(0, r.processed - rechecking)} checked, ${rechecking} to recheck`,
          )}
          value={Math.max(0, r.processed - rechecking)}
          max={r.total || 1}
        />
      )}
      <p>
        {tr("등록", "Added")} {r.new_versions}
        {tr("건 · 중복", " · Duplicates")} {r.duplicates}
        {tr("건 · 실패", " · Failed")} {r.failed}
        {tr("건", "")}
      </p>
      {(r.undated > 0 || r.conflicts > 0) && (
        <small>
          {tr("등록 당시 날짜 미상", "Date unknown at import")} {r.undated}
          {tr("건", "")}
          {r.conflicts > 0 &&
            tr(" · 날짜 불일치 ", " · Date mismatch ") +
              r.conflicts +
              tr("건", "")}
        </small>
      )}
      {Object.keys(r.reasons).length > 0 && (
        <details>
          <summary>{tr("처리 내역", "Processing details")}</summary>
          {Object.entries(r.reasons).map(([key, n]) => (
            <p key={key}>
              {reasons()[key] ?? tr("기타", "Other")} {n}
              {tr("건", "")}
            </p>
          ))}
        </details>
      )}
    </div>
  );
}

export function emptyReason(c?: Counts | null) {
  if (!c)
    return tr(
      "가져올 수 있는 파일이 없어요. 파일 형식과 제외 범위를 확인하세요.",
      "No files to import. Check formats and exclusions.",
    );
  if (c.excludedFolders || c.excluded)
    return c.unsupported
      ? tr(
          "제외한 항목 외에는 지원하지 않는 파일만 있어요.",
          "All remaining files have unsupported formats.",
        )
      : tr(
          "확인한 항목이 모두 제외됐어요. 제외한 폴더 안은 열지 않았어요.",
          "Everything was excluded. Excluded folders were not opened.",
        );
  return c.unsupported
    ? tr(
        "가져올 수 있는 파일이 없어요. 확인한 ",
        "No files to import. Unsupported formats found in ",
      ) +
        c.checked.toLocaleString(locale()) +
        tr("개 모두 지원하지 않는 형식이에요.", " files.")
    : tr(
        "이 폴더와 하위 폴더에 확인할 수 있는 일반 파일이 없어요.",
        "No regular files to check in this folder or its subfolders.",
      );
}
export function importResult(status: Status) {
  const r = status.report;
  if (status.error) return message(status.error);
  if (status.enumerating)
    return (
      tr("파일 확인 중 · 지금까지 ", "Checking files · ") +
      (r.counts?.checked ?? 0).toLocaleString(locale()) +
      tr("개 확인", " checked")
    );
  if (status.running)
    return (
      tr("가져오는 중 · ", "Importing · ") +
      r.processed +
      " / " +
      r.total +
      tr("개 처리", " processed")
    );
  if (status.stopped || (!status.single_file && status.resumable))
    return tr(
      "가져오기를 멈췄어요. 이미 추가한 기록은 남아 있어요.",
      "Import stopped. Records already added are kept.",
    );
  if (!r.total) return emptyReason(r.counts);
  if (r.failed)
    return (
      r.new_versions +
      tr("건 추가 · ", " added · ") +
      r.failed +
      tr(
        "개를 가져오지 못했어요. 처리 내역을 확인하세요.",
        " failed. Review processing details.",
      )
    );
  if (!r.new_versions)
    return tr(
      "모두 이미 등록된 파일이에요. 새로 추가한 기록은 없어요.",
      "All files were already imported. No new records.",
    );
  return (
    tr("새 기록 ", "New records added · ") +
    r.new_versions +
    tr("건을 추가했어요.", "") +
    (r.duplicates
      ? tr(" 이미 등록된 파일 ", " Already imported and skipped · ") +
        r.duplicates +
        tr("개는 건너뛰었어요.", "")
      : "")
  );
}
export function Formats() {
  const ref = useRef<HTMLDialogElement>(null);
  return (
    <>
      <button className="link" onClick={() => ref.current?.showModal()}>
        {tr("지원 형식 보기", "View supported formats")}
      </button>
      <dialog
        className="deskDialog"
        ref={ref}
        aria-label={tr("지원하는 파일 형식", "Supported file formats")}
      >
        <div className="spread">
          <h2>{tr("지원하는 파일 형식", "Supported file formats")}</h2>
          <button
            aria-label={tr("닫기", "Close")}
            onClick={() => ref.current?.close()}
          >
            <Icon name="close" />
          </button>
        </div>
        <p>{tr("그림 · PSD, KRA, AI, CLIP", "Art · PSD, KRA, AI, CLIP")}</p>
        <p>
          {tr(
            "문서 · HWPX, DOCX, XLSX, PPTX",
            "Documents · HWPX, DOCX, XLSX, PPTX",
          )}
        </p>
        <p>{tr("설계와 3D · DWG, BLEND", "Design and 3D · DWG, BLEND")}</p>
        <p>
          {tr(
            "영상, 음악, 게임 · PRPROJ, RPP, TSCN",
            "Video, audio and games · PRPROJ, RPP, TSCN",
          )}
        </p>
        <p>
          {tr(
            "파일을 실제로 열 수 있어야 기록돼요.",
            "Files must open successfully to be recorded.",
          )}
        </p>
        <button className="solid" onClick={() => ref.current?.close()}>
          {tr("확인", "OK")}
        </button>
      </dialog>
    </>
  );
}
export function Survey({ counts: c }: { counts: Counts }) {
  return (
    <p>
      {tr("일반 파일", "Regular files")} {c.checked.toLocaleString(locale())}
      {tr("개 확인 · 가져오기 대상", " checked · Eligible")} {c.candidates}
      {tr("개 · 미지원", " · Unsupported")} {c.unsupported}
      {tr("개 · 제외 파일", " · Excluded files")} {c.excluded}
      {tr("개 · 제외 폴더", " · Excluded folders")} {c.excludedFolders}
      {tr("개", "")}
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
      title={tr("과거 작업 가져오기", "Import past work")}
      heading={
        project.scopeRevision === undefined || project.tracking
          ? undefined
          : running
            ? status?.enumerating
              ? tr("가져올 파일 확인 중", "Checking files to import")
              : tr("가져오는 중", "Importing")
            : checking
              ? tr("파일을 확인하고 있어요", "Checking files")
              : counts === null
                ? tr("폴더 확인 필요", "Check folder")
                : !counts?.candidates
                  ? tr("가져올 수 있는 파일이 없어요", "No files to import")
                  : show
                    ? tr("과거 작업 가져오기", "Import past work")
                    : tr("파일 확인 완료", "File check complete")
      }
      close={close}
    >
      <p className={ui.location}>
        <Icon name="folder" />
        {project.name} {tr("· 하위 폴더 포함", "· Including subfolders")}
      </p>
      {project.scopeRevision !== undefined && !running && !project.tracking && (
        <div>
          {checking ? (
            <p role="status">
              {checked
                ? tr("지금까지 ", "So far · ") +
                  checked.toLocaleString(locale()) +
                  tr(
                    "개 확인 · 창을 닫아도 계속돼요.",
                    " checked · Continues when you close this window.",
                  )
                : tr("파일을 확인하고 있어요.", "Checking files.")}
            </p>
          ) : counts ? (
            <>
              {!!counts.candidates && (
                <p>
                  {tr("총", "Total")} {counts.checked.toLocaleString(locale())}
                  {tr("개 중", " · Eligible")}{" "}
                  {counts.candidates.toLocaleString(locale())}
                  {tr(
                    "개를 가져올 수 있어요. 이미 등록한 파일은 건너뛰어요.",
                    ". Files already imported will be skipped.",
                  )}
                </p>
              )}
              <details>
                <summary>
                  {tr(
                    "확인한 파일과 제외 내역",
                    "Checked files and exclusions",
                  )}
                </summary>
                <Survey counts={counts} />
                <small>
                  {tr(
                    "이 기기에서만 분석해요. 파일이 잠겨 있거나 손상되면 가져오지 못할 수 있어요.",
                    "Analysis stays on this device. Locked or damaged files may fail to import.",
                  )}
                </small>
              </details>
              {!counts?.candidates && (
                <>
                  <p className="warn">
                    {emptyReason(counts).replace(
                      tr(
                        "가져올 수 있는 파일이 없어요. ",
                        "No files to import. ",
                      ),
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
                      {tr("다른 폴더 선택", "Choose another folder")}
                    </button>
                  )}
                </>
              )}
            </>
          ) : (
            <p>
              {counts === null
                ? tr(
                    "전체 폴더를 확인하지 못했어요. 권한을 확인하세요.",
                    "Could not check the entire folder. Check permissions.",
                  )
                : tr("파일을 확인하고 있어요.", "Checking files.")}
            </p>
          )}
          <button
            disabled={busy || checking}
            className="link"
            onClick={onRefresh}
          >
            {tr("파일 다시 확인", "Recheck files")}
          </button>
        </div>
      )}
      {project.tracking && (
        <>
          <p>
            {tr(
              "새 버전을 가져오려면 실시간 기록을 잠시 멈추세요. 파일과 앱 기록이 함께 멈춰요.",
              "Pause live recording to import a new version. Both file and app recording will pause.",
            )}
          </p>
          <button className="border" onClick={pause}>
            {tr("작업 기록 일시 정지", "Pause recording")}
          </button>
        </>
      )}
      {!running && !project.tracking && (
        <details className={ui.exclude} open={!!excluded}>
          <summary>{tr("제외 경로 추가", "Add exclusions")}</summary>
          <textarea
            aria-label={tr("제외할 경로", "Paths to exclude")}
            rows={2}
            value={excluded}
            onChange={(e) => {
              approve(undefined);

              change(e.target.value);
            }}
            disabled={busy}
            placeholder={tr(
              "예시 폴더/개인 문서.docx",
              "Example/Personal document.docx",
            )}
          />
          <p className={s.notice}>
            {tr(
              "한 줄에 한 경로씩 입력하세요. 가져오기를 시작하면 기존 제외 목록에 추가되며 해제할 수 없습니다.",
              "Enter one path per line. Exclusions become permanent when you start the import.",
            )}
          </p>
        </details>
      )}
      {running && (
        <p className={s.notice}>
          {tr(
            "이 창을 닫아도 가져오기는 계속됩니다.",
            "Import continues if you close this window.",
          )}
        </p>
      )}
      {status?.enumerating && (
        <p role="status">
          {tr("가져올 파일을 확인하고 있습니다.", "Checking files to import.")}{" "}
          {r?.counts &&
            tr(
              `지금까지 ${r.counts.checked.toLocaleString(locale())}개 확인`,
              `${r.counts.checked.toLocaleString(locale())} checked so far`,
            )}
          {r &&
            r.total > 0 &&
            tr(
              ` 이전 진행 ${r.processed} / ${r.total}`,
              ` Previous progress ${r.processed} / ${r.total}`,
            )}
        </p>
      )}
      {show && !status.enumerating && !running && !error && (
        <div className={r.failed || !r.total ? "warn" : "notice"} role="status">
          {importResult(status)}
          {r.finished_at && (
            <small>
              {new Date(r.finished_at).toLocaleString(locale())}{" "}
              {tr("확인", "checked")}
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
          {tr(
            "이어서 가져오면 기존 파일을 다시 확인합니다. 제외 경로를 추가하면 목록을 새로 만듭니다.",
            "Resuming rechecks existing files. Adding exclusions rebuilds the list.",
          )}
        </p>
      )}
      {error && <p role="alert">{error}</p>}
      {confirm && (
        <p className="warn" role="alert">
          {tr("제외 경로", "Exclusions")}{" "}
          {excluded.split("\n").filter(Boolean).length}
          {tr(
            "개를 추가하면 해제할 수 없어요. 계속하려면 다시 눌러 주세요.",
            " are permanent. Press again to continue.",
          )}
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
              ? tr("중지", "Stop")
              : tr("가져오기 중지", "Stop import")}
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
                ? tr("제외하고 가져오기", "Exclude and import")
                : stopped
                  ? tr("폴더 이어서 가져오기", "Resume folder import")
                  : project.scopeRevision !== undefined
                    ? tr("파일 ", "Import ") +
                      quantity(counts?.candidates ?? 0, "개 가져오기", "file")
                    : !show || single
                      ? tr("폴더 전체 가져오기", "Import entire folder")
                      : tr("폴더 다시 가져오기", "Import folder again")}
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
              ? tr("제외하고 파일 선택", "Exclude and choose file")
              : tr("파일 하나 선택", "Choose one file")}
          </button>
        )}
        {error && (
          <button disabled={busy} onClick={() => run({ kind: "status" })}>
            {tr("상태 다시 확인", "Recheck status")}
          </button>
        )}
        {show && !running && r.total > 0 && (
          <button disabled={busy} className="border" onClick={view}>
            {tr("작업 기록 보기", "View work log")}
          </button>
        )}
      </div>
    </Modal>
  );
}

function label(row: Row) {
  const { observation: o, observed_at } = row.record;
  const when = o.date
    ? tr("작업일 ", "Work date ") + o.date
    : observed_at
      ? tr("관측 ", "Observed ") + observed_at.replace("T", " ").slice(0, 16)
      : tr("날짜 미상", "Unknown date");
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
        {parts[1]} {tr("· 원본 시간대 미상", "· Original time zone unknown")}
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
    embedded: tr("문서 수정일", "Document modified"),
    file: tr("파일 수정일", "File modified"),
    manual: tr("직접 입력", "Entered manually"),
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
        {tr("이전 버전 제안 확인", "Review earlier version suggestion")}
      </button>
    );
  if (result.pending)
    return (
      <p role="status">
        {tr("이전 버전 후보 확인 중…", "Checking for earlier versions…")}
      </p>
    );
  const choice = result.candidate;
  return (
    <section
      className={s.sample}
      aria-label={tr(
        "실험용 이전 버전 제안",
        "Experimental version suggestion",
      )}
    >
      {choice ? (
        <>
          <p>
            {tr("이전 버전 후보 ·", "Possible earlier version ·")}{" "}
            {label(choice)} {tr("· 기록", "· Record")} {choice.id}
          </p>
          <p>
            {tr(
              "연속된 버전 번호와 서로 다른 문단 수정",
              "Consecutive version numbers and edits to different paragraphs",
            )}
          </p>
          <button
            className={s.secondary}
            onClick={() => {
              setResult(undefined);
              review();
            }}
          >
            {tr("무시", "Ignore")}
          </button>
          <button className={s.secondary} onClick={() => review(choice)}>
            {tr("후보 검토", "Review candidate")}
          </button>
        </>
      ) : (
        <p role="status">{tr("제안 보류", "Defer suggestion")}</p>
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
      <small>
        {tr(
          "기기 분석일보다 늦어 작업일로 쓸 수 없음",
          "After the local analysis date · Cannot be the work date",
        )}
      </small>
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
          ? tr(
              "다른 수정이 저장되었습니다. 창을 닫고 다시 확인하세요.",
              "Another edit was saved. Close and check again.",
            )
          : message(e),
      );
    } finally {
      block(false);
    }
  }
  return (
    <Modal title={tr("과거 기록 편집", "Edit imported record")} close={close}>
      <div>
        <p className={ui.location}>
          <Icon name="doc" />
          {row.relative}
        </p>
        {marks && (marks.insertions > 0 || marks.deletions > 0) && (
          <p className={s.notice}>
            {tr(
              "문서에 남은 변경 표시 · 삽입",
              "Tracked changes in document · Insertions",
            )}{" "}
            {marks.insertions}
            {tr("건 · 삭제", " · Deletions")} {marks.deletions}
            {tr("건", "")}
          </p>
        )}
        {row.record.analyzed_at && (
          <p className={s.notice}>
            {tr("기기 분석일", "Local analysis date")}{" "}
            {displayDate(row.record.analyzed_at.slice(0, 10))}{" "}
            {tr("· 작업일과 별도", "· Separate from work date")}
          </p>
        )}
      </div>
      {evidence && (evidence.embedded_day || evidence.file_day) && (
        <div className={s.sample}>
          <small>
            {evidence.conflict
              ? tr(
                  "두 날짜가 다릅니다. 작업일을 모르면 비워 두세요.",
                  "The dates differ. Leave blank if the work date is unknown.",
                )
              : tr("작업일 후보", "Possible work date")}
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
                {tr("문서 수정일", "Document modified")} {evidence.embedded_day}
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
                {tr("파일 수정일", "File modified")} {evidence.file_day}
              </span>
              {evidenceTime(evidence.file_stamp)}
              {laterThanAnalysis(evidence.file_day)}
            </button>
          )}
        </div>
      )}
      <label>
        {tr("작업일", "Work date")}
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
        <p role="alert">
          {tr(
            "다른 수정이 저장되었습니다. 창을 닫고 다시 확인하세요.",
            "Another edit was saved. Close and check again.",
          )}
        </p>
      )}
      <p className={s.notice}>
        {day
          ? source
            ? tr("작업일 근거 · ", "Work date source · ") + provenance()[source]
            : tr("기존 지정일 · 근거 미상", "Previous date · Source unknown")
          : tr("날짜 미상", "Unknown date")}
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
          ? tr("작업일 지우기", "Clear work date")
          : tr("작업일 저장", "Save work date")}
      </button>
      {row.earlier != null ? (
        <>
          <p className={s.notice}>
            {tr("이전 버전 ·", "Earlier version ·")}{" "}
            {earlier
              ? label(earlier) + tr(" · 기록 ", " · Record ") + earlier.id
              : tr("확인할 수 없음", "Unavailable")}
          </p>
          <button
            className={s.secondary}
            disabled={busy || changed || stale}
            onClick={() => apply({ kind: "separate", later: row.id, revision })}
          >
            {tr("연결 해제", "Unlink")}
          </button>
          {earlier && intermediates.length > 0 && (
            <details>
              <summary>
                {tr("중간 버전 넣기", "Insert intermediate version")}
              </summary>
              <label>
                {tr("중간 버전", "Intermediate version")}
                <select
                  value={candidate ? insertChoice : ""}
                  disabled={busy || changed || stale}
                  onChange={(e) => setInsertChoice(e.target.value)}
                >
                  <option value="">
                    {tr(
                      "연결할 과거 기록 선택",
                      "Choose imported record to link",
                    )}
                  </option>
                  {intermediates.map((item) => (
                    <option key={item.id} value={choiceKey(item)}>
                      {label(item)} {tr("· 기록", "· Record")} {item.id}
                    </option>
                  ))}
                </select>
              </label>
              {candidate && (
                <p className={s.notice}>
                  {tr("기록", "Record")} {earlier.id} {tr("→ 기록", "→ Record")}{" "}
                  {candidate.id} {tr("→ 기록", "→ Record")} {row.id}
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
                {tr("두 연결 저장", "Save both links")}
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
              {tr("이전 버전", "Earlier version")}
              <select
                ref={picker}
                value={previous}
                disabled={busy || changed || stale}
                onChange={(e) => select(e.target.value)}
              >
                <option value="">
                  {tr(
                    "같은 작업의 이전 버전 선택",
                    "Choose an earlier version of this work",
                  )}
                </option>
                {options.map((item) => (
                  <option key={item.id} value={item.id}>
                    {label(item)} {tr("· 기록", "· Record")} {item.id}
                  </option>
                ))}
              </select>
            </label>
            {selected && (
              <p className={s.notice}>
                {label(selected)} {tr("· 기록", "· Record")} {selected.id} ·{" "}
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
              {tr("이전 버전 연결", "Link earlier version")}
            </button>
          </>
        )
      )}
      {row.earlier == null && !options.length && (
        <p className={s.notice}>
          {tr(
            "연결할 수 있는 이전 버전이 없습니다.",
            "No earlier versions available to link.",
          )}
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
            ? tr("두 연결 함께 되돌리기", "Undo both links")
            : tr("마지막 수정 되돌리기", "Undo last edit")}
        </button>
      )}
      <p className={s.notice}>
        {wording(
          "import.dates",
          "작업일과 연결을 수정해도 원본 파일은 그대로 유지됩니다.",
          "Editing dates or links leaves the original file unchanged.",
        )}
      </p>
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
          ? tr(
              "이력이 바뀌었습니다. 창을 닫고 다시 확인하세요.",
              "History changed. Close and check again.",
            )
          : message(e),
      );
    } finally {
      block(false);
    }
  }
  return (
    <Modal title={tr("이력 정정", "Correct history")} close={close}>
      <div className={s.sample}>
        {prior.length ? (
          <>
            <button
              className={s.pathLink}
              disabled={busy}
              onClick={() => navigate(currentPath(row), false)}
            >
              {tr("현재 위치 ·", "Current location ·")} {currentPath(row)}
            </button>
            {prior.map((name) => (
              <button
                className={s.pathLink}
                key={name}
                disabled={busy}
                onClick={() => navigate(name, true)}
              >
                {tr("이전 위치 ·", "Previous location ·")} {name}
              </button>
            ))}
          </>
        ) : (
          <p>
            {tr("현재 위치 ·", "Current location ·")} {currentPath(row)}
          </p>
        )}
        <p>
          {tr("저장 당시 ·", "At save ·")} {label(row)} · {summary(row)}
        </p>
        <p>
          {row.previous == null
            ? tr("이전 버전 연결 없음", "No earlier version linked")
            : previous
              ? tr("이전 버전 · ", "Earlier version · ") + label(previous)
              : tr("이전 버전 확인 불가", "Earlier version unavailable")}
        </p>
      </div>
      <WorkLinks key={project.id + ":" + row.id} row={row} project={project} />
      <p className={s.notice}>
        {wording(
          "import.original",
          "저장 당시의 원본 기록은 그대로 유지됩니다. 정정한 기록의 비교값은 미상으로 표시하며, 새 미리보기와 내보내기에서 제외합니다.",
          "The original record is preserved. Corrected records show unknown comparisons and are excluded from new previews and exports.",
        )}
      </p>
      {view && (
        <button className={s.secondary} disabled={busy} onClick={view}>
          {tr("연결된 파일 이력 보기", "View linked file history")}
        </button>
      )}
      {row.previous != null && (
        <button
          disabled={busy}
          className={s.secondary}
          onClick={() => apply({ kind: "live_separate", later: row.id })}
        >
          {tr("연결 해제", "Unlink")}
        </button>
      )}
      {options.some((item) => item.id !== row.previous) && (
        <>
          <p className={s.notice}>
            {tr(
              "연결 검토 · 같은 형식의 이전 기록입니다. 같은 작업의 버전인지 확인한 뒤 연결하세요.",
              "Review link · Earlier records of the same format. Make sure they belong to the same work before linking.",
            )}
          </p>
          <label>
            {tr("이전 버전 선택", "Choose earlier version")}
            <select
              disabled={busy}
              value={choice}
              onChange={(e) => select(e.target.value)}
            >
              <option value="">
                {tr(
                  "같은 형식의 이전 저장본 선택",
                  "Choose earlier save of the same format",
                )}
              </option>
              {options
                .filter((item) => item.id !== row.previous)
                .map((item) => (
                  <option key={item.id} value={item.id}>
                    {label(item)} {tr("· 기록", "· Record")} {item.id}
                  </option>
                ))}
            </select>
          </label>
          {selected && (
            <p className={s.notice}>
              {label(selected)} {tr("· 기록", "· Record")} {selected.id} ·{" "}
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
            {tr("이전 버전 연결", "Link earlier version")}
          </button>
          <button disabled={busy} onClick={close}>
            {tr("지금은 보류", "Defer for now")}
          </button>
        </>
      )}
      {row.correction && (
        <button
          disabled={busy}
          className={s.secondary}
          onClick={() => apply({ kind: "live_restore", later: row.id })}
        >
          {tr("원래대로 되돌리기", "Revert")}
        </button>
      )}
      {!row.correction && row.previous == null && !options.length && (
        <p className={s.notice}>
          {tr(
            "이 프로젝트에 연결할 수 있는 같은 형식의 이전 저장본이 없습니다.",
            "No earlier save of this format is available to link in this project.",
          )}
        </p>
      )}
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}

function WorkLinks({ row, project }: { row: Row; project: Project }) {
  const labels = {
    variant_of: tr("시안의 원본", "Original for this variant"),
    export_of: tr("출력본의 원본", "Source of this export"),
    uses: tr("참고한 파일", "Reference file"),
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
          ? tr(
              "서로를 원본으로 연결할 수 없습니다.",
              "This would create a loop.",
            )
          : tr("파일을 다시 확인하세요.", "Check the files and retry."),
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
      <summary>{tr("작품 연결", "Related files")}</summary>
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
                    {tr("작품 연결 해제", "Unlink file")}
                  </button>
                </div>
              ),
          )}
          {!!choices.length && (
            <>
              <select
                style={{ width: "100%" }}
                aria-label={tr("관계", "Relationship")}
                value={kind}
                onChange={(e) => setKind(e.target.value)}
                disabled={busy}
              >
                <option value="">
                  {tr("관계 선택", "Choose relationship")}
                </option>
                {Object.entries(labels).map(([v, label]) => (
                  <option key={v} value={v}>
                    {label}
                  </option>
                ))}
              </select>
              <select
                style={{ width: "100%" }}
                aria-label={tr("상대 파일", "Other file")}
                value={target}
                onChange={(e) => select(e.target.value)}
                disabled={busy}
              >
                <option value="">{tr("파일 선택", "Choose file")}</option>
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
                {tr("연결", "Link")}
              </button>
            </>
          )}
          {error && <p role="alert">{error}</p>}
        </div>
      )}
    </details>
  );
}
