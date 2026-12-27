import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { catalog, isLocale, locales } from "./catalogRuntime";
import { locale, t } from "./i18n";
import { bytes } from "./media";
import { seconds } from "./SessionApps";
import { Icon } from "./Icons";
import { useSlots } from "./slots";
import {
  defaultOptions,
  reportError,
  type Receipt,
  type ReportOptions,
  type Status,
  type Summary,
} from "./report";
import { ReportDialog, VerifyReport } from "./VerifyReport";
import css from "./report.module.css";

const dateTime = (ms: number) => new Date(ms).toLocaleString(locale());
const cancel = (jobId: string) =>
  invoke("report_cancel", { jobId }).catch(() => {});

function Scope({ summary: s, pages }: { summary: Summary; pages: number }) {
  const entries = [
    [t("report.exceptions"), s.exceptions],
    [t("report.excludedSaves"), s.excluded],
    [t("journal.sessions2"), s.sessions],
    [t("report.work"), seconds(s.workMs)],
    [t("journal.files2"), s.files],
    [t("journal.saves3"), s.events],
    [t("activityOverview.observed"), s.observed],
    [t("journal.imported"), s.imported],
    [t("activityOverview.rescan"), s.rescans],
    [t("workLog.correction"), s.corrected],
    [t("journal.paused"), s.pausedMs == null ? undefined : seconds(s.pausedMs)],
    [t("windowCapture.gap"), s.gaps],
    [t("import.unsupportedFormat"), s.unsupported],
    [t("journal.scenes"), s.scenes],
    [t("report.images"), s.images],
    [t("report.omittedImages"), s.scenes - s.images],
    [t("journal.apps"), s.apps],
    [t("report.maskedApps"), s.maskedApps],
    [t("report.excludedApps"), s.excludedApps],
    [
      t("report.recordings"),
      s.unavailableRecordings ? t("journal.unknown") : s.recordings,
    ],
  ] as const;
  return (
    <>
      <p>
        <b>{t("report.pages", { pages })}</b> · ≈ {bytes(s.byteLength)} ·
        record.json
      </p>
      {s.cutoffMs != null && (
        <p>
          {s.firstMs != null ? dateTime(s.firstMs) : t("journal.unknown")} –{" "}
          {dateTime(s.cutoffMs)}
        </p>
      )}
      {s.unavailableRecordings && (
        <p role="status">{t("report.unavailableRecordings")}</p>
      )}
      {s.unavailableScenes && (
        <p role="status">{t("report.unavailableScenes")}</p>
      )}
      <dl className={css.counts}>
        {entries.map(
          ([name, count]) =>
            count != null && (
              <div key={name}>
                <dt>{name}</dt>
                <dd>{count.toLocaleString(locale())}</dd>
              </div>
            ),
        )}
      </dl>
    </>
  );
}

type ProjectProps = { projectId: string; recording: boolean };

function Draft({
  projectId,
  options,
  back,
  issued,
}: {
  projectId: string;
  options: ReportOptions;
  back: (error?: string) => void;
  issued: (receipt: Receipt) => void;
}) {
  const [status, update] = useState<Status>({ stage: "collecting" });
  const [page, go] = useState(1);
  const [loaded, markLoaded] = useState<number>();
  const [zoom, resize] = useState(1);
  const [preview, show] = useState<{ page: number; src: string }>();
  const [signing, sign] = useState(false);
  const job = useRef<string | undefined>(undefined);
  const pages = status.stage === "ready" ? status.pages : 0;
  const src = preview?.page === page ? preview.src : undefined;

  // This component owns one immutable set of options and the corresponding
  // native job. Even if prepare resolves after Back, discard that job.
  useEffect(() => {
    let closed = false;
    let timer: number | undefined;
    async function poll(jobId: string) {
      try {
        const next = await invoke<Status>("report_status", { jobId });
        if (closed) return;
        if (next.stage === "failed") throw next.error;
        update(next);
        if (next.stage !== "ready")
          timer = window.setTimeout(() => void poll(jobId), 350);
      } catch (error) {
        if (!closed) back(reportError(error));
      }
    }
    invoke<string>("report_prepare", { projectId, options }).then(
      (jobId) => {
        if (closed) {
          void cancel(jobId);
          return;
        }
        job.current = jobId;
        void poll(jobId);
      },
      (error) => {
        if (!closed) back(reportError(error));
      },
    );
    return () => {
      closed = true;
      clearTimeout(timer);
      if (job.current) void cancel(job.current);
      job.current = undefined;
    };
  }, [projectId, options, back]);
  useEffect(() => {
    if (!pages) return;
    let closed = false;
    invoke<string>("report_preview", { jobId: job.current, page }).then(
      (src) => {
        if (closed) return;
        if (!src.startsWith("data:image/png;base64,")) {
          back(reportError(null));
          return;
        }
        show({ page, src });
      },
      (error) => {
        if (!closed) back(reportError(error));
      },
    );
    return () => {
      closed = true;
    };
  }, [pages, page, back]);

  useEffect(() => {
    if (!pages || signing) return;
    function turn(event: KeyboardEvent) {
      if (
        event.target instanceof HTMLSelectElement ||
        event.target instanceof HTMLInputElement ||
        event.metaKey ||
        event.altKey ||
        event.ctrlKey
      )
        return;
      if (event.key !== "ArrowRight" && event.key !== "ArrowLeft") return;
      event.preventDefault();
      go((current) =>
        Math.max(
          1,
          Math.min(pages, current + (event.key === "ArrowRight" ? 1 : -1)),
        ),
      );
    }
    window.addEventListener("keydown", turn);
    return () => window.removeEventListener("keydown", turn);
  }, [pages, signing]);

  async function issue() {
    const jobId = job.current;
    if (!jobId || signing || !src || loaded !== page) return;
    sign(true);
    try {
      const receipt = await invoke<Receipt | null>("report_issue", { jobId });
      if (job.current !== jobId) return;
      if (!receipt) {
        sign(false);
        return;
      }
      job.current = undefined;
      issued(receipt);
    } catch (error) {
      if (job.current === jobId) back(reportError(error));
    }
  }
  if (status.stage !== "ready" || signing)
    return (
      <>
        <p role="status">
          {signing
            ? t("report.signing")
            : status.stage === "rendering"
              ? t("report.rendering")
              : t("report.collecting")}
        </p>
        <progress aria-label={t("recording.viewProgress")} />
        <button onClick={() => back()}>{t("folderConflict.cancel")}</button>
      </>
    );
  return (
    <>
      <Scope summary={status.summary} pages={pages} />
      <div className={css.tools}>
        <button
          disabled={page <= 1}
          onClick={() => go(page - 1)}
          aria-label={t("tree.previous")}
        >
          ←
        </button>
        <label>
          <input
            key={page}
            type="number"
            aria-label={t("report.page")}
            min={1}
            max={pages}
            defaultValue={page}
            onKeyDown={(event) => {
              if (event.key === "Enter") event.currentTarget.blur();
            }}
            onBlur={({ currentTarget: input }) => {
              const n = input.valueAsNumber;
              if (Number.isInteger(n) && n >= 1 && n <= pages) go(n);
              else input.value = String(page);
            }}
          />{" "}
          / {pages}
        </label>
        <button
          disabled={page >= pages}
          onClick={() => go(page + 1)}
          aria-label={t("tree.next")}
        >
          →
        </button>
        <label>
          {t("workTimeline.zoom")}{" "}
          <select value={zoom} onChange={(e) => resize(Number(e.target.value))}>
            {[1, 1.5, 2, 3].map((n) => (
              <option key={n} value={n}>
                {n * 100}%
              </option>
            ))}
          </select>
        </label>
      </div>
      <div
        className={css.viewport}
        key={page}
        tabIndex={0}
        aria-label={t("report.preview")}
      >
        <span>{t("report.preview")}</span>
        {src ? (
          <img
            src={src}
            alt={t("report.preview") + " " + page}
            data-zoom={zoom}
            draggable={false}
            onLoad={() => markLoaded(page)}
            onContextMenu={(event) => event.preventDefault()}
            onError={() => back(reportError(null))}
          />
        ) : (
          <progress aria-label={t("report.preview")} />
        )}
      </div>
      <p>{t("report.privacy")}</p>
      <div className="actions">
        <button className="border" onClick={() => back()}>
          {t("journal.back")}
        </button>
        <button
          className="solid"
          disabled={!src || loaded !== page}
          onClick={issue}
        >
          {t("report.issue")} · hhh offline 버전 생성
        </button>
      </div>
    </>
  );
}

function RecordSummary({
  projectId,
  receipt,
  forget,
}: {
  projectId: string;
  receipt: Receipt;
  forget?: () => void;
}) {
  const { ReportActions } = useSlots();
  const [copied, copy] = useState<boolean>();
  return (
    <section className={css.receipt}>
      <h3>
        {t("report.number")} <code>{receipt.reportId}</code>
      </h3>
      <p>
        {t("report.issued")} · {dateTime(receipt.issuedMs)}
      </p>
      <p>
        {t("report.cutoff")} · {dateTime(receipt.cutoffMs)}
      </p>
      <p>
        {t("report.pages", { pages: receipt.pages })} ·{" "}
        {bytes(receipt.byteLength)}
      </p>
      <p>
        SHA-256 <code>{receipt.sha256}</code>
      </p>
      {receipt.saved === false && <p role="alert">{t("report.unsaved")}</p>}
      <div className="actions">
        <button
          className="border"
          onClick={async () => {
            try {
              await navigator.clipboard.writeText(receipt.sha256);
              copy(true);
            } catch {
              copy(false);
            }
          }}
        >
          {t("report.copy")}
        </button>
        <VerifyReport expected={receipt.sha256} />
        {forget && <button onClick={forget}>{t("report.forget")}</button>}
      </div>
      {copied !== undefined && (
        <p role="status">
          {copied ? t("workLog.copied") : t("report.copyFailed")}
        </p>
      )}
      {ReportActions && (
        <ReportActions projectId={projectId} reportId={receipt.reportId} />
      )}
    </section>
  );
}

function History({ projectId }: { projectId: string }) {
  const [items, setItems] = useState<Receipt[]>();
  const [error, setError] = useState("");
  useEffect(() => {
    invoke<Receipt[]>("report_history", { projectId }).then(setItems, (err) =>
      setError(reportError(err)),
    );
  }, [projectId]);
  async function forget(reportId: string) {
    if (!window.confirm(t("report.confirmForget"))) return;
    setError("");
    try {
      await invoke("report_forget", { projectId, reportId });
      setItems((old) => old?.filter((item) => item.reportId !== reportId));
    } catch (e) {
      setError(reportError(e));
    }
  }
  return (
    <>
      {error && <p role="alert">{error}</p>}
      {!error && !items && <progress aria-label={t("report.history")} />}
      {items?.length === 0 && <p>{t("activityOverview.noRecords")}</p>}
      {items?.map((item) => (
        <RecordSummary
          key={item.reportId}
          projectId={projectId}
          receipt={item}
          forget={() => void forget(item.reportId)}
        />
      ))}
    </>
  );
}

function ReportForm({
  projectId,
  recording,
  close,
}: ProjectProps & { close: () => void }) {
  const [options, edit] = useState(defaultOptions);
  const [view, move] = useState<"start" | "preview" | "history" | Receipt>(
    "start",
  );
  const [error, setError] = useState("");
  const back = useCallback((reason = "") => {
    setError(reason);
    move("start");
  }, []);
  useEffect(() => {
    if (recording && view === "preview") back(t("report.recording"));
  }, [recording, view, back]);
  const title =
    view === "start"
      ? t("report.create")
      : view === "preview"
        ? t("report.preview")
        : view === "history"
          ? t("report.history")
          : t("report.saved");
  return (
    <ReportDialog title={title} close={close}>
      {view === "start" ? (
        <>
          <p>{t("report.scope")}</p>
          {error && <p role="alert">{error}</p>}
          <div className={css.fields}>
            <label className={css.field}>
              {t("report.name")}
              <input
                maxLength={80}
                value={options.projectLabel}
                autoComplete="off"
                onChange={(e) =>
                  edit({ ...options, projectLabel: e.target.value })
                }
              />
            </label>
            <label className={css.field}>
              {t("report.creator")}
              <input
                maxLength={80}
                value={options.creatorLabel}
                autoComplete="off"
                onChange={(e) =>
                  edit({ ...options, creatorLabel: e.target.value })
                }
              />
            </label>
            <label className={css.field}>
              {t("language.label")}
              <select
                value={options.locale}
                onChange={(e) => {
                  const value = e.target.value;
                  if (isLocale(value)) edit({ ...options, locale: value });
                }}
              >
                {locales.map((tag) => (
                  <option key={tag} value={tag} lang={tag}>
                    {catalog[tag].name}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <div className={css.options}>
            <label>
              <input
                type="checkbox"
                checked={options.includeImages}
                onChange={(e) =>
                  edit({ ...options, includeImages: e.target.checked })
                }
              />
              {t("report.includeImages")}
            </label>
            <label>
              <input
                type="checkbox"
                checked={options.includeApps}
                onChange={(e) =>
                  edit({
                    ...options,
                    includeApps: e.target.checked,
                    showAppNames: false,
                  })
                }
              />
              {t("report.includeApps")}
            </label>
            <label>
              <input
                type="checkbox"
                checked={options.showAppNames}
                disabled={!options.includeApps}
                onChange={(e) =>
                  edit({ ...options, showAppNames: e.target.checked })
                }
              />
              {t("report.showAppNames")}
            </label>
          </div>
          <p>{t("report.privacy")}</p>
          {recording && <p role="status">{t("report.recording")}</p>}
          <div className="spread">
            <button className="border" onClick={() => move("history")}>
              {t("report.history")}
            </button>
            <button
              className="solid"
              disabled={recording || !options.projectLabel.trim()}
              onClick={() => move("preview")}
            >
              {t("report.preview")}
            </button>
          </div>
        </>
      ) : view === "preview" ? (
        <Draft
          projectId={projectId}
          options={options}
          back={back}
          issued={move}
        />
      ) : (
        <>
          <p>{t("report.transfer")}</p>
          <div className="actions">
            <button
              className="border"
              onClick={() => {
                edit(defaultOptions());
                back();
              }}
            >
              {t("report.again")}
            </button>
            {view !== "history" && (
              <button onClick={() => move("history")}>
                {t("report.history")}
              </button>
            )}
          </div>
          {view === "history" ? (
            <History projectId={projectId} />
          ) : (
            <RecordSummary projectId={projectId} receipt={view} />
          )}
        </>
      )}
    </ReportDialog>
  );
}

export function ProjectReport(props: ProjectProps) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        data-project-report=""
        className="border"
        onClick={() => setOpen(true)}
      >
        <Icon name="doc" />
        {t("report.create")}
      </button>
      {open && (
        <ReportForm
          key={props.projectId}
          {...props}
          close={() => setOpen(false)}
        />
      )}
    </>
  );
}
