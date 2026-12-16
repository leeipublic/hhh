import { tr } from "./i18n.js";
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
    ? tr("이관 완료", "Migration complete")
    : tr("이관 중", "Migrating");
  return tr(
    `${progress} · ${status.mapped}/${status.total}건${status.forward_only ? tr(" · 복제본 사용이 시작되어 이전 형식으로 복구할 수 없습니다.", " · The copy is in use. The old format cannot be restored.") : ""}`,
    `${progress} · ${status.mapped}/${status.total}${status.forward_only ? tr(" · 복제본 사용이 시작되어 이전 형식으로 복구할 수 없습니다.", " · The copy is in use. The old format cannot be restored.") : ""}`,
  );
}

// Copy progress alone says nothing about whether the rehearsal reader
// switched. A full copy can be stale even when the row counts still match.
function describeCopy({ staged, staged_state: state }: Report) {
  const unavailable = tr(
    "복제본 전환 상태를 확인할 수 없습니다.",
    "Could not verify the switch to the copy.",
  );
  if (state === "stale")
    return tr(
      "이력 원본이 바뀌어 복제본으로 전환할 수 없습니다.",
      "The original history changed. Cannot switch to the copy.",
    );
  if (state === "forward_only" || staged?.forward_only)
    return tr(
      "복제본에 쓰기를 시작해 이전 형식으로 돌아갈 수 없습니다.",
      "The copy has been written to. Cannot revert to the old format.",
    );
  if (!staged) return state == null ? "" : unavailable;
  if (!validProgress(staged)) return unavailable;
  switch (state) {
    case "selected":
      return staged.complete
        ? tr(
            `복제본 읽기 선택 · ${staged.mapped}/${staged.total}건. 읽을 때 백업과 폴더를 다시 확인합니다.`,
            `Read from copy · ${staged.mapped}/${staged.total}. The backup and folder will be checked again when read.`,
          )
        : unavailable;
    case "reverted":
      return tr(
        "기존 형식 읽기로 복귀했습니다.",
        "Switched back to reading the old format.",
      );
    case "staged":
    case null:
    case undefined:
      return tr(`복제본 ${describe(staged)}`, `Copy ${describe(staged)}`);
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
    show(
      tr("이력 저장 상태를 확인하고 있습니다.", "Checking history storage."),
    );
    try {
      const result = await invoke<Report | null>("history_storage", { id });
      if (!result) {
        show(tr("아직 저장된 이력이 없습니다.", "No history yet."));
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
            ? tr(
                `현재 이력 ${current.total}건 · 기존 형식 유지`,
                `Records ${current.total} · Original format`,
              )
            : tr(
                `읽기 전용 이력 · ${describe(current)}`,
                `Read-only history · ${describe(current)}`,
              );
        show(copy ? `${active}. ${copy}` : active);
      }
    } catch {
      show(
        tr(
          "이력 저장 상태를 확인하지 못했습니다. 저장 위치와 잠금 해제 상태를 확인하세요.",
          "Could not check history storage. Check the location and make sure it is unlocked.",
        ),
      );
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
          ? tr("이 프로젝트의 저장 상태 점검", "Check storage for this project")
          : tr("이력 저장 상태 확인", "Check history storage")}
      </button>
      <p role="status" hidden={!message}>
        {message}
      </p>
    </div>
  );
}
