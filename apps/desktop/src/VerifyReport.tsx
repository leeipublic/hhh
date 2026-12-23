import { invoke } from "@tauri-apps/api/core";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { t } from "./i18n";
import { useSlots } from "./slots";
import { Icon } from "./Icons";
import { fingerprint, reportError, type Verification } from "./report";
import css from "./report.module.css";

export function ReportDialog({
  title,
  close,
  children,
}: {
  title: string;
  close: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.scrollTop = 0;
    dialog.querySelector("h2")?.focus({ preventScroll: true });
  }, [title]);
  return (
    <dialog
      ref={ref}
      className={css.dialog}
      aria-label={title}
      onKeyDown={(event) => {
        if (event.key === "Escape") event.stopPropagation();
      }}
      onCancel={(event) => {
        event.stopPropagation();
        event.preventDefault();
        close();
      }}
    >
      <div className={css.header}>
        <h2 tabIndex={-1}>{title}</h2>
        <button type="button" aria-label={t("import.close")} onClick={close}>
          <Icon name="close" />
        </button>
      </div>
      {children}
    </dialog>
  );
}

function VerificationResult({ result }: { result: Verification }) {
  const { signature, comparison, attachment } = result;
  const status = (
    <strong className={signature === "intact" ? undefined : css.problem}>
      {t(`report.signature.${signature}`)}
    </strong>
  );
  const reference = (
    <strong className={comparison === "different" ? css.problem : undefined}>
      {t(
        `report.comparison.${comparison === "no_reference" ? "noReference" : comparison}`,
      )}
    </strong>
  );
  return (
    <section role="status" className={css.receipt}>
      {comparison === "different" ? (
        <>
          {reference}
          {status}
        </>
      ) : (
        <>
          {status}
          {reference}
        </>
      )}
      <p className={attachment === "mismatch" ? css.problem : undefined}>
        {t(`report.attachment.${attachment}`)}
      </p>
      {result.trust === "self_signed" && <p>{t("report.selfSigned")}</p>}
      {result.reportId && (
        <p>
          {t("report.number")} <code>{result.reportId}</code>
        </p>
      )}
      {result.sha256 && (
        <p>
          SHA-256 <code>{result.sha256}</code>
        </p>
      )}
      <p>{t("report.limits")}</p>
    </section>
  );
}

function Recipient({
  expected,
  close,
}: {
  expected?: string;
  close: () => void;
}) {
  const [value, setValue] = useState(expected ?? "");
  const { ReportRecovery } = useSlots();
  const [result, setResult] = useState<Verification | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const expectedSha256 = fingerprint(value);
  async function verify() {
    if (busy || expectedSha256 === undefined) return;
    setBusy(true);
    setError("");
    setResult(null);
    try {
      setResult(
        await invoke<Verification | null>("report_verify", { expectedSha256 }),
      );
    } catch (e) {
      setError(reportError(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <ReportDialog title={t("report.verify")} close={close}>
      <p>{t("report.received")}</p>
      <label className={css.field}>
        {t("report.reference")}
        <input
          type="text"
          spellCheck={false}
          autoComplete="off"
          readOnly={!!expected}
          disabled={busy}
          value={value}
          aria-invalid={expectedSha256 === undefined}
          onChange={(event) => {
            setValue(event.target.value);
            setError("");
            setResult(null);
          }}
        />
      </label>
      {expectedSha256 === undefined && (
        <p role="alert">{t("report.invalidHash")}</p>
      )}
      <button
        className="solid"
        disabled={busy || expectedSha256 === undefined}
        onClick={verify}
      >
        {t("report.choose")}
      </button>
      {busy && <progress aria-label={t("report.verify")} />}
      {error && <p role="alert">{error}</p>}
      {result && <VerificationResult result={result} />}
      {ReportRecovery && !expected && <ReportRecovery />}
    </ReportDialog>
  );
}

export function VerifyReport({ expected }: { expected?: string }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        type="button"
        className={css.verify}
        onClick={() => setOpen(true)}
      >
        {!expected && <Icon name="doc" />}
        {expected ? t("report.compare") : t("report.verify")}
      </button>
      {open && <Recipient expected={expected} close={() => setOpen(false)} />}
    </>
  );
}
