import { useLayoutEffect, useRef } from "react";
import { tr } from "./i18n.js";
export type Conflict = {
  kind: "inside" | "contains";
  selectedName: string;
  projects: { id: string; name: string }[];
};
export function FolderConflict({
  value,
  close,
  open,
  pick,
}: {
  value: Conflict;
  close: () => void;
  open: (id: string) => void;
  pick: () => void;
}) {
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
      onCancel={close}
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
      <p>{value.selectedName}</p>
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
        <button className="primary" onClick={pick}>
          {tr("다른 폴더 선택", "Choose another folder")}
        </button>
      </div>
    </dialog>
  );
}
