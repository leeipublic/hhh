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
const errors: Record<string, string> = {
  invalid_link: "같은 작업의 서로 다른 버전을 고르세요.",
  cycle: "이미 연결된 버전입니다. 이전 연결을 확인하세요.",
  missing_basis: "비교 자료가 없습니다. 원본을 다시 가져오세요.",
  incomplete:
    "일부 폴더나 파일을 읽지 못했습니다. 접근 권한을 확인하고 다시 시도하세요.",
  invalid_date: "분석한 날까지의 유효한 작업일을 입력하세요.",
  not_imported: "가져온 기록만 편집할 수 있습니다.",
  unknown_record: "기록을 찾지 못했습니다. 목록을 다시 확인하세요.",
  limited: "파일이 비교 한도를 초과했습니다.",
  root_changed: "폴더가 바뀌었습니다. 원래 폴더를 복원하세요.",
  scope: "제외 경로와 폴더 권한을 확인하세요.",
  outside_scope: "프로젝트 폴더 안의 경로만 입력하세요.",
  busy: "과거 작업을 가져오는 중입니다. 완료 후 다시 시도하세요.",
  pause_required: "제외 경로를 추가하려면 실시간 기록을 먼저 멈추세요.",
  full: "저장 공간을 확보한 뒤 다시 시작하세요.",
  stale: "기록 상태가 바뀌었습니다. 이어서 가져오세요.",
  storage: "저장 위치의 권한과 여유 공간을 확인하세요.",
};
const message = (e: unknown) =>
  errors[String(e)] ?? "작업을 완료하지 못했습니다. 다시 시도하세요.";
const reasons: Record<string, string> = {
  mismatch: "확장자와 다른 형식",
  damaged: "손상된 문서",
  unsupported: "지원하지 않는 형식",
  encrypted: "암호화된 문서",
  limited: "분석 한도 초과",
  unstable: "저장 중",
  locked: "잠긴 파일",
  outside_scope: "폴더 범위 밖",
  unavailable: "접근할 수 없음",
  read: "읽기 실패",
  tracking: "실시간 기록 중",
};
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
      className={title === "과거 작업 가져오기" ? "deskDialog" : s.preview}
      aria-labelledby="import-title"
      onCancel={(event) => {
        if (event.currentTarget === event.target) close();
      }}
    >
      <header className="spread">
        <h2 id="import-title">{heading ?? title}</h2>
        <button aria-label="닫기" onClick={close}>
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
      ? "기존 파일 재확인 중"
      : "가져오는 중"
    : stopped
      ? "중지됨"
      : failed
        ? "가져오기 중단"
        : "가져오기 완료";
  return (
    <div className={s.sample}>
      <strong aria-live="polite">
        {single ? "파일 하나 · " : stopped ? "폴더 · " : ""}
        {title} · {r.processed} / {r.total}
      </strong>
      {(running || stopped) && !single && (
        <p className={s.notice}>
          미처리 {remaining}건 · 재확인 남음 {rechecking}건
        </p>
      )}
      {running && (
        <progress
          className={ui.progress}
          aria-label="이번 실행에서 확인한 파일"
          aria-valuetext={`${Math.max(0, r.processed - rechecking)}개 확인, ${rechecking}개 재확인 예정`}
          value={Math.max(0, r.processed - rechecking)}
          max={r.total || 1}
        />
      )}
      <p>
        등록 {r.new_versions}건 · 중복 {r.duplicates}건 · 실패 {r.failed}건
      </p>
      {(r.undated > 0 || r.conflicts > 0) && (
        <small>
          등록 당시 날짜 미상 {r.undated}건
          {r.conflicts > 0 && " · 날짜 불일치 " + r.conflicts + "건"}
        </small>
      )}
      {Object.keys(r.reasons).length > 0 && (
        <details>
          <summary>처리 내역</summary>
          {Object.entries(r.reasons).map(([key, n]) => (
            <p key={key}>
              {reasons[key] ?? "기타"} {n}건
            </p>
          ))}
        </details>
      )}
    </div>
  );
}

export function emptyReason(c?: Counts | null) {
  if (!c)
    return "가져올 수 있는 파일이 없어요. 파일 형식과 제외 범위를 확인하세요.";
  if (c.excludedFolders || c.excluded)
    return c.unsupported
      ? "제외한 항목 외에는 지원하지 않는 파일만 있어요."
      : "확인한 항목이 모두 제외됐어요. 제외한 폴더 안은 열지 않았어요.";
  return c.unsupported
    ? "가져올 수 있는 파일이 없어요. 확인한 " +
        c.checked.toLocaleString() +
        "개 모두 지원하지 않는 형식이에요."
    : "이 폴더와 하위 폴더에 확인할 수 있는 일반 파일이 없어요.";
}
export function importResult(status: Status) {
  const r = status.report;
  if (status.error) return message(status.error);
  if (status.enumerating)
    return (
      "파일 확인 중 · 지금까지 " +
      (r.counts?.checked ?? 0).toLocaleString() +
      "개 확인"
    );
  if (status.running)
    return "가져오는 중 · " + r.processed + " / " + r.total + "개 처리";
  if (status.stopped || (!status.single_file && status.resumable))
    return "가져오기를 멈췄어요. 이미 추가한 기록은 남아 있어요.";
  if (!r.total) return emptyReason(r.counts);
  if (r.failed)
    return (
      r.new_versions +
      "건 추가 · " +
      r.failed +
      "개를 가져오지 못했어요. 처리 내역을 확인하세요."
    );
  if (!r.new_versions)
    return "모두 이미 등록된 파일이에요. 새로 추가한 기록은 없어요.";
  return (
    "새 기록 " +
    r.new_versions +
    "건을 추가했어요." +
    (r.duplicates
      ? " 이미 등록된 파일 " + r.duplicates + "개는 건너뛰었어요."
      : "")
  );
}
export function Formats() {
  const ref = useRef<HTMLDialogElement>(null);
  return (
    <>
      <button className="link" onClick={() => ref.current?.showModal()}>
        지원 형식 보기
      </button>
      <dialog className="deskDialog" ref={ref} aria-label="지원하는 파일 형식">
        <div className="spread">
          <h2>지원하는 파일 형식</h2>
          <button aria-label="닫기" onClick={() => ref.current?.close()}>
            <Icon name="close" />
          </button>
        </div>
        <p>그림 · PSD, KRA, AI, CLIP</p>
        <p>문서 · HWPX, DOCX, XLSX, PPTX</p>
        <p>설계와 3D · DWG, BLEND</p>
        <p>영상, 음악, 게임 · PRPROJ, RPP, TSCN</p>
        <p>파일을 실제로 열 수 있어야 기록돼요.</p>
        <button className="solid" onClick={() => ref.current?.close()}>
          확인
        </button>
      </dialog>
    </>
  );
}
export function Survey({ counts: c }: { counts: Counts }) {
  return (
    <p>
      일반 파일 {c.checked.toLocaleString()}개 확인 · 가져오기 대상{" "}
      {c.candidates}개 · 미지원 {c.unsupported}개 · 제외 파일 {c.excluded}개 ·
      제외 폴더 {c.excludedFolders}개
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
      title="과거 작업 가져오기"
      heading={
        project.scopeRevision === undefined || project.tracking
          ? undefined
          : running
            ? status?.enumerating
              ? "가져올 파일 확인 중"
              : "가져오는 중"
            : checking
              ? "파일을 확인하고 있어요"
              : counts === null
                ? "폴더 확인 필요"
                : !counts?.candidates
                  ? "가져올 수 있는 파일이 없어요"
                  : show
                    ? "과거 작업 가져오기"
                    : "파일 확인 완료"
      }
      close={close}
    >
      <p className={ui.location}>
        <Icon name="folder" />
        {project.name} · 하위 폴더 포함
      </p>
      {project.scopeRevision !== undefined && !running && !project.tracking && (
        <div>
          {checking ? (
            <p role="status">
              {checked
                ? "지금까지 " +
                  checked.toLocaleString() +
                  "개 확인 · 창을 닫아도 계속돼요."
                : "파일을 확인하고 있어요."}
            </p>
          ) : counts ? (
            <>
              {!!counts.candidates && (
                <p>
                  총 {counts.checked.toLocaleString()}개 중{" "}
                  {counts.candidates.toLocaleString()}개를 가져올 수 있어요.
                  이미 등록한 파일은 건너뛰어요.
                </p>
              )}
              <details>
                <summary>확인한 파일과 제외 내역</summary>
                <Survey counts={counts} />
                <small>
                  이 기기에서만 분석해요. 파일이 잠겨 있거나 손상되면 가져오지
                  못할 수 있어요.
                </small>
              </details>
              {!counts?.candidates && (
                <>
                  <p className="warn">
                    {emptyReason(counts).replace(
                      "가져올 수 있는 파일이 없어요. ",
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
                      다른 폴더 선택
                    </button>
                  )}
                </>
              )}
            </>
          ) : (
            <p>
              {counts === null
                ? "전체 폴더를 확인하지 못했어요. 권한을 확인하세요."
                : "파일을 확인하고 있어요."}
            </p>
          )}
          <button
            disabled={busy || checking}
            className="link"
            onClick={onRefresh}
          >
            파일 다시 확인
          </button>
        </div>
      )}
      {project.tracking && (
        <>
          <p>
            새 버전을 가져오려면 실시간 기록을 잠시 멈추세요. 파일과 앱 기록이
            함께 멈춰요.
          </p>
          <button className="border" onClick={pause}>
            작업 기록 일시 정지
          </button>
        </>
      )}
      {!running && !project.tracking && (
        <details className={ui.exclude} open={!!excluded}>
          <summary>제외 경로 추가</summary>
          <textarea
            aria-label="제외할 경로"
            rows={2}
            value={excluded}
            onChange={(e) => {
              approve(undefined);

              change(e.target.value);
            }}
            disabled={busy}
            placeholder="예시 폴더/개인 문서.docx"
          />
          <p className={s.notice}>
            한 줄에 한 경로씩 입력하세요. 가져오기를 시작하면 기존 제외 목록에
            추가되며 해제할 수 없습니다.
          </p>
        </details>
      )}
      {running && (
        <p className={s.notice}>이 창을 닫아도 가져오기는 계속됩니다.</p>
      )}
      {status?.enumerating && (
        <p role="status">
          가져올 파일을 확인하고 있습니다.{" "}
          {r?.counts && `지금까지 ${r.counts.checked.toLocaleString()}개 확인`}
          {r && r.total > 0 && ` 이전 진행 ${r.processed} / ${r.total}`}
        </p>
      )}
      {show && !status.enumerating && !running && !error && (
        <div className={r.failed || !r.total ? "warn" : "notice"} role="status">
          {importResult(status)}
          {r.finished_at && (
            <small>
              {new Date(r.finished_at).toLocaleString("ko-KR")} 확인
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
          이어서 가져오면 기존 파일을 다시 확인합니다. 제외 경로를 추가하면
          목록을 새로 만듭니다.
        </p>
      )}
      {error && <p role="alert">{error}</p>}
      {confirm && (
        <p className="warn" role="alert">
          제외 경로 {excluded.split("\n").filter(Boolean).length}개를 추가하면
          해제할 수 없어요. 계속하려면 다시 눌러 주세요.
        </p>
      )}
      <div className="actions">
        {running ? (
          <button
            disabled={busy}
            className={s.secondary}
            onClick={() => run({ kind: "stop" })}
          >
            {project.scopeRevision === undefined ? "중지" : "가져오기 중지"}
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
                ? "제외하고 가져오기"
                : stopped
                  ? "폴더 이어서 가져오기"
                  : project.scopeRevision !== undefined
                    ? "파일 " + (counts?.candidates ?? 0) + "개 가져오기"
                    : !show || single
                      ? "폴더 전체 가져오기"
                      : "폴더 다시 가져오기"}
            </button>
          )
        )}
        {!running && !project.tracking && status && (
          <button
            className="border"
            disabled={busy}
            onClick={() => submit("pick")}
          >
            {confirm === "pick" ? "제외하고 파일 선택" : "파일 하나 선택"}
          </button>
        )}
        {error && (
          <button disabled={busy} onClick={() => run({ kind: "status" })}>
            상태 다시 확인
          </button>
        )}
        {show && !running && r.total > 0 && (
          <button disabled={busy} className="border" onClick={view}>
            작업 기록 보기
          </button>
        )}
      </div>
    </Modal>
  );
}

function label(row: Row) {
  const { observation: o, observed_at } = row.record;
  const when = o.date
    ? "작업일 " + o.date
    : observed_at
      ? "관측 " + observed_at.replace("T", " ").slice(0, 16)
      : "날짜 미상";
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
  if (offset === "-00:00") return <small>{parts[1]} · 원본 시간대 미상</small>;
  return (
    <small>
      {parts[1]} UTC
      {offset === "Z" || offset === "z" || offset === "+00:00" ? "" : offset}
    </small>
  );
}

const provenance = {
  embedded: "문서 수정일",
  file: "파일 수정일",
  manual: "직접 입력",
} as const;
type Source = keyof typeof provenance;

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
        이전 버전 제안 확인
      </button>
    );
  if (result.pending) return <p role="status">이전 버전 후보 확인 중…</p>;
  const choice = result.candidate;
  return (
    <section className={s.sample} aria-label="실험용 이전 버전 제안">
      {choice ? (
        <>
          <p>
            이전 버전 후보 · {label(choice)} · 기록 {choice.id}
          </p>
          <p>연속된 버전 번호와 서로 다른 문단 수정</p>
          <button
            className={s.secondary}
            onClick={() => {
              setResult(undefined);
              review();
            }}
          >
            무시
          </button>
          <button className={s.secondary} onClick={() => review(choice)}>
            후보 검토
          </button>
        </>
      ) : (
        <p role="status">제안 보류</p>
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
          ? "다른 수정이 저장되었습니다. 창을 닫고 다시 확인하세요."
          : message(e),
      );
    } finally {
      block(false);
    }
  }
  return (
    <Modal title="과거 기록 편집" close={close}>
      <div>
        <p className={ui.location}>
          <Icon name="doc" />
          {row.relative}
        </p>
        {marks && (marks.insertions > 0 || marks.deletions > 0) && (
          <p className={s.notice}>
            문서에 남은 변경 표시 · 삽입 {marks.insertions}건 · 삭제{" "}
            {marks.deletions}건
          </p>
        )}
        {row.record.analyzed_at && (
          <p className={s.notice}>
            기기 분석일 {row.record.analyzed_at.slice(0, 10)} · 작업일과 별도
          </p>
        )}
      </div>
      {evidence && (evidence.embedded_day || evidence.file_day) && (
        <div className={s.sample}>
          <small>
            {evidence.conflict
              ? "두 날짜가 다릅니다. 작업일을 모르면 비워 두세요."
              : "작업일 후보"}
          </small>
          {evidence.embedded_day && (
            <button
              className={ui.choice}
              disabled={busy || stale}
              aria-pressed={
                source === "embedded" && day === evidence.embedded_day
              }
              onClick={() => choose(evidence.embedded_day!, "embedded")}
            >
              <span>문서 수정일 {evidence.embedded_day}</span>
              {evidenceTime(evidence.embedded_stamp)}
            </button>
          )}
          {evidence.file_day && (
            <button
              className={ui.choice}
              disabled={busy || stale}
              aria-pressed={source === "file" && day === evidence.file_day}
              onClick={() => choose(evidence.file_day!, "file")}
            >
              <span>파일 수정일 {evidence.file_day}</span>
              {evidenceTime(evidence.file_stamp)}
            </button>
          )}
        </div>
      )}
      <label>
        작업일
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
          다른 수정이 저장되었습니다. 창을 닫고 다시 확인하세요.
        </p>
      )}
      <p className={s.notice}>
        {day
          ? source
            ? "작업일 근거 · " + provenance[source]
            : "기존 지정일 · 근거 미상"
          : "날짜 미상"}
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
        {!day && observation.date ? "작업일 지우기" : "작업일 저장"}
      </button>
      {row.earlier != null ? (
        <>
          <p className={s.notice}>
            이전 버전 ·{" "}
            {earlier
              ? label(earlier) + " · 기록 " + earlier.id
              : "확인할 수 없음"}
          </p>
          <button
            className={s.secondary}
            disabled={busy || changed || stale}
            onClick={() => apply({ kind: "separate", later: row.id, revision })}
          >
            연결 해제
          </button>
          {earlier && intermediates.length > 0 && (
            <details>
              <summary>중간 버전 넣기</summary>
              <label>
                중간 버전
                <select
                  value={candidate ? insertChoice : ""}
                  disabled={busy || changed || stale}
                  onChange={(e) => setInsertChoice(e.target.value)}
                >
                  <option value="">연결할 과거 기록 선택</option>
                  {intermediates.map((item) => (
                    <option key={item.id} value={choiceKey(item)}>
                      {label(item)} · 기록 {item.id}
                    </option>
                  ))}
                </select>
              </label>
              {candidate && (
                <p className={s.notice}>
                  기록 {earlier.id} → 기록 {candidate.id} → 기록 {row.id}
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
                두 연결 저장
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
              이전 버전
              <select
                ref={picker}
                value={previous}
                disabled={busy || changed || stale}
                onChange={(e) => select(e.target.value)}
              >
                <option value="">같은 작업의 이전 버전 선택</option>
                {options.map((item) => (
                  <option key={item.id} value={item.id}>
                    {label(item)} · 기록 {item.id}
                  </option>
                ))}
              </select>
            </label>
            {selected && (
              <p className={s.notice}>
                {label(selected)} · 기록 {selected.id} · {summary(selected)}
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
              이전 버전 연결
            </button>
          </>
        )
      )}
      {row.earlier == null && !options.length && (
        <p className={s.notice}>연결할 수 있는 이전 버전이 없습니다.</p>
      )}
      {row.can_undo && (
        <button
          className={s.secondary}
          disabled={busy || changed || stale}
          onClick={() =>
            apply({ kind: "undo_history", revision, later: row.id })
          }
        >
          {row.paired_undo ? "두 연결 함께 되돌리기" : "마지막 수정 되돌리기"}
        </button>
      )}
      <p className={s.notice}>
        작업일과 연결을 수정해도 원본 파일은 그대로 유지됩니다.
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
          ? "이력이 바뀌었습니다. 창을 닫고 다시 확인하세요."
          : message(e),
      );
    } finally {
      block(false);
    }
  }
  return (
    <Modal title="이력 정정" close={close}>
      <div className={s.sample}>
        {prior.length ? (
          <>
            <button
              className={s.pathLink}
              disabled={busy}
              onClick={() => navigate(currentPath(row), false)}
            >
              현재 위치 · {currentPath(row)}
            </button>
            {prior.map((name) => (
              <button
                className={s.pathLink}
                key={name}
                disabled={busy}
                onClick={() => navigate(name, true)}
              >
                이전 위치 · {name}
              </button>
            ))}
          </>
        ) : (
          <p>현재 위치 · {currentPath(row)}</p>
        )}
        <p>
          저장 당시 · {label(row)} · {summary(row)}
        </p>
        <p>
          {row.previous == null
            ? "이전 버전 연결 없음"
            : previous
              ? "이전 버전 · " + label(previous)
              : "이전 버전 확인 불가"}
        </p>
      </div>
      <p className={s.notice}>
        저장 당시의 원본 기록은 그대로 유지됩니다.
        정정한 기록의 비교값은 미상으로 표시하며, 새 미리보기와 내보내기에서
        제외합니다.
      </p>
      {view && (
        <button className={s.secondary} disabled={busy} onClick={view}>
          연결된 파일 이력 보기
        </button>
      )}
      {row.previous != null && (
        <button
          disabled={busy}
          className={s.secondary}
          onClick={() => apply({ kind: "live_separate", later: row.id })}
        >
          연결 해제
        </button>
      )}
      {options.some((item) => item.id !== row.previous) && (
        <>
          <p className={s.notice}>
            연결 검토 · 같은 형식의 이전 기록입니다. 같은 작업의 버전인지 확인한
            뒤 연결하세요.
          </p>
          <label>
            이전 버전 선택
            <select
              disabled={busy}
              value={choice}
              onChange={(e) => select(e.target.value)}
            >
              <option value="">같은 형식의 이전 저장본 선택</option>
              {options
                .filter((item) => item.id !== row.previous)
                .map((item) => (
                  <option key={item.id} value={item.id}>
                    {label(item)} · 기록 {item.id}
                  </option>
                ))}
            </select>
          </label>
          {selected && (
            <p className={s.notice}>
              {label(selected)} · 기록 {selected.id} · {summary(selected)}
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
            이전 버전 연결
          </button>
          <button disabled={busy} onClick={close}>
            지금은 보류
          </button>
        </>
      )}
      {row.correction && (
        <button
          disabled={busy}
          className={s.secondary}
          onClick={() => apply({ kind: "live_restore", later: row.id })}
        >
          원래대로 되돌리기
        </button>
      )}
      {!row.correction && row.previous == null && !options.length && (
        <p className={s.notice}>
          이 프로젝트에 연결할 수 있는 같은 형식의 이전 저장본이 없습니다.
        </p>
      )}
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}
