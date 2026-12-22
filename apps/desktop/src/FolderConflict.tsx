import { t as localize } from "./i18n.js";
import { invoke } from "@tauri-apps/api/core";
import { useLayoutEffect, useRef, useState } from "react";
import { splitFailure } from "./errorText";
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
  const [failure, fail] = useState<unknown>();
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
    } catch (code) {
      fail(code);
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
          ? localize("folderConflict.alreadyInsideAProject")
          : localize("folderConflict.thisFolderContainsExistingProjects")}
      </h2>
      {stage === "busy" ? (
        <p role="status">{localize("folderConflict.checkingTheNewProject")}</p>
      ) : stage === "confirm" ? (
        <>
          <p>
            {localize(
              "folderConflict.futureChangesToSelectedNameWillBeRecorded",
              {
                selectedName: String(value.selectedName),
                name: String(value.projects[0].name),
              },
            )}
          </p>
          <div className="spread">
            <button onClick={close}>{localize("folderConflict.cancel")}</button>
            <button className="primary" onClick={confirm}>
              {localize("folderConflict.confirmSplit")}
            </button>
          </div>
        </>
      ) : (
        <>
          <p>{value.selectedName}</p>
          {stage === "error" && <p role="alert">{splitFailure(failure)}</p>}
          <div style={{ maxHeight: "40vh", overflow: "auto" }}>
            {value.projects.map((p) => (
              <div key={p.id} className="spread">
                <strong style={{ overflowWrap: "anywhere" }}>{p.name}</strong>
                <button onClick={() => open(p.id)}>
                  {localize("folderConflict.openExistingProject")}
                </button>
              </div>
            ))}
          </div>
          <div className="spread">
            <button onClick={close}>{localize("folderConflict.cancel")}</button>
            {inside && token && stage === "offer" && (
              <button onClick={() => set("confirm")}>
                {localize("folderConflict.registerSeparately")}
              </button>
            )}
            <button className="primary" onClick={pick}>
              {localize("folderConflict.chooseAnotherFolder")}
            </button>
          </div>
        </>
      )}
    </dialog>
  );
}
