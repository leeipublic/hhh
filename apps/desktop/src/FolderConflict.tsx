import { invoke } from "@tauri-apps/api/core";
import { useLayoutEffect, useRef, useState } from "react";
import { tr } from "./i18n.js";
export type Conflict = {
  kind: "inside" | "contains";
  selectedName: string;
  splitToken?: string;
  revision?: number;
  projects: { id: string; name: string }[];
};
export function FolderConflict({
  value,
  close: dismiss,
  open: select,
  pick: choose,
  refresh,
}: {
  value: Conflict;
  close: () => void;
  open: (id: string) => void;
  pick: () => void;
  refresh: () => Promise<unknown>;
}) {
  const [stage, set] = useState<"offer" | "confirm" | "busy" | "error">(
    "offer",
  );
  const token = value.splitToken;
  const cancel = () => {
    if (token) void invoke("cancel_split", { token }).catch(() => {});
  };
  const close = () => {
    cancel();
    dismiss();
  };
  const open = (id: string) => {
    cancel();
    select(id);
  };
  const pick = () => {
    cancel();
    choose();
  };
  const confirm = async () => {
    set("busy");
    try {
      const id = await invoke<string>("split_project", {
        token,
        revision: value.revision,
      });
      await refresh();
      select(id);
    } catch {
      set("error");
    }
  };
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  const inside = value.kind === "inside";
  return (
    <dialog
      ref={dialog}
      className="deskDialog"
      onCancel={(e) => {
        e.preventDefault();
        if (stage !== "busy") close();
      }}
      aria-labelledby="folder-overlap"
    >
      <h2 id="folder-overlap" style={{ overflowWrap: "anywhere" }}>
        {inside
          ? tr("이미 프로젝트에 포함된 폴더입니다", "Already inside a project")
          : tr(
              "이 폴더에 등록된 프로젝트가 있습니다",
              "This folder contains existing projects",
            )}
      </h2>
      {stage === "busy" ? (
        <p role="status">
          {tr("새 프로젝트를 확인하고 있어요…", "Checking the new project…")}
        </p>
      ) : stage === "confirm" ? (
        <>
          <p>
            {tr(
              `앞으로 ‘${value.selectedName}’의 변경은 새 프로젝트에서만 기록합니다. 이전 기록은 ‘${value.projects[0].name}’에 남습니다.`,
              `Future changes to ${value.selectedName} will be recorded only in the new project. Previous work remains in ${value.projects[0].name}.`,
            )}
          </p>
          <div className="spread">
            <button onClick={close}>{tr("취소", "Cancel")}</button>
            <button className="primary" onClick={confirm}>
              {tr("분리 확인", "Confirm split")}
            </button>
          </div>
        </>
      ) : (
        <>
          <p>{value.selectedName}</p>
          {stage === "error" && (
            <p role="alert">
              {tr(
                "분리 상태를 확인하고 폴더를 다시 선택해 주세요.",
                "Check the projects and select the folder again.",
              )}
            </p>
          )}
          <div style={{ maxHeight: "40vh", overflow: "auto" }}>
            {value.projects.map((p) => (
              <div key={p.id} className="spread">
                <strong style={{ overflowWrap: "anywhere" }}>{p.name}</strong>
                <button onClick={() => open(p.id)}>
                  {tr("기존 프로젝트 열기", "Open existing project")}
                </button>
              </div>
            ))}
          </div>
          <div className="spread">
            <button onClick={close}>{tr("취소", "Cancel")}</button>
            {inside && token && stage === "offer" && (
              <button onClick={() => set("confirm")}>
                {tr("독립 프로젝트로 등록", "Register separately")}
              </button>
            )}
            <button className="primary" onClick={pick}>
              {tr("다른 폴더 선택", "Choose another folder")}
            </button>
          </div>
        </>
      )}
    </dialog>
  );
}
