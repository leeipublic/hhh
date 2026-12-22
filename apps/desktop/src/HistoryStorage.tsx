import { t as localize, tr } from "./i18n.js";
import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import s from "./work.module.css";

type Status = {
  schema: number;
  total: number;
  mapped: number;
  complete: boolean;
  forward_only: boolean;
};
type Report = {
  current: Status;
  staged: Status | null;
  staged_state?:
    | "staged"
    | "selected"
    | "reverted"
    | "stale"
    | "forward_only"
    | null;
};

function validProgress(status: Status) {
  return (
    status.schema === 2 &&
    Number.isSafeInteger(status.mapped) &&
    Number.isSafeInteger(status.total) &&
    status.mapped >= 0 &&
    status.mapped <= status.total &&
    typeof status.complete === "boolean" &&
    (!status.complete || status.mapped === status.total)
  );
}

function describe(status: Status) {
  const progress = status.complete
    ? localize("historyStorage.migrationComplete")
    : localize("historyStorage.migrating");
  return tr(
    `${progress} · ${status.mapped}/${status.total}건${status.forward_only ? localize("historyStorage.theCopyIsInUseTheOld") : ""}`,
    `${progress} · ${status.mapped}/${status.total}${status.forward_only ? localize("historyStorage.theCopyIsInUseTheOld") : ""}`,
  );
}

// Copy progress alone says nothing about whether the rehearsal reader
// switched. A full copy can be stale even when the row counts still match.
function describeCopy({ staged, staged_state: state }: Report) {
  const unavailable = localize("historyStorage.couldNotVerifyTheSwitchToThe");
  if (state === "stale")
    return localize("historyStorage.theOriginalHistoryChangedCannotSwitchTo");
  if (state === "forward_only" || staged?.forward_only)
    return localize("historyStorage.theCopyHasBeenWrittenToCannot");
  if (!staged) return state == null ? "" : unavailable;
  if (!validProgress(staged)) return unavailable;
  switch (state) {
    case "selected":
      return staged.complete
        ? localize("historyStorage.readFromCopyMappedTotalTheBackup", {
            mapped: String(staged.mapped),
            total: String(staged.total),
          })
        : unavailable;
    case "reverted":
      return localize("historyStorage.switchedBackToReadingTheOldFormat");
    case "staged":
    case null:
    case undefined:
      return localize("historyStorage.copyDescribestaged", {
        describestaged: String(describe(staged)),
      });
    default:
      return unavailable;
  }
}

// The caller keys this panel by project so late replies never cross selections.
export function HistoryStorage({
  id,
  compact,
}: {
  id: string;
  compact?: boolean;
}) {
  const [message, show] = useState("");
  const [busy, setBusy] = useState(false);
  async function check() {
    setBusy(true);
    show(localize("historyStorage.checkingHistoryStorage"));
    try {
      const result = await invoke<Report | null>("history_storage", { id });
      if (!result) {
        show(localize("historyStorage.noHistoryYet"));
      } else {
        const { current } = result;
        if (
          current.schema === 1
            ? !Number.isSafeInteger(current.total) || current.total < 0
            : !validProgress(current)
        )
          throw Error("invalid storage status");
        const copy = describeCopy(result);
        const active =
          current.schema === 1
            ? localize("historyStorage.recordsTotalOriginalFormat", {
                total: String(current.total),
              })
            : localize("historyStorage.readOnlyHistoryDescribecurrent", {
                describecurrent: String(describe(current)),
              });
        show(copy ? `${active}. ${copy}` : active);
      }
    } catch {
      show(localize("historyStorage.couldNotCheckHistoryStorageCheckThe"));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className={s.exclusions}>
      <button
        type="button"
        aria-disabled={busy}
        onClick={() => {
          if (!busy) void check();
        }}
      >
        {compact
          ? localize("historyStorage.checkStorageForThisProject")
          : localize("historyStorage.checkHistoryStorage")}
      </button>
      <p role="status" hidden={!message}>
        {message}
      </p>
    </div>
  );
}
