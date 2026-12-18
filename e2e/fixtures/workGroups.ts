import type {
  Observation,
  summarize,
} from "../../apps/desktop/src/workSummary.js";

export type Scope = { path: string; days: ReturnType<typeof summarize> };

// A bare harness for the grouped work summary. It is passed to
// page.evaluate on an empty document, so it must stay self-contained: no
// imports at run time, no bridge and no network.
export function mountGroups({
  scopes,
  rows,
}: {
  scopes: Scope[];
  rows: Observation[];
}) {
  const make = <K extends keyof HTMLElementTagNameMap>(
    tag: K,
    text = "",
  ): HTMLElementTagNameMap[K] => {
    const node = document.createElement(tag);
    if (text) node.textContent = text;
    return node;
  };
  const kinds: Record<Observation["kind"], string> = {
    baseline: "첫 관측",
    save: "저장",
    move: "위치 변경",
    rescan: "재검사",
    historical: "과거 작업",
  };
  const style = make("style");
  style.textContent = [
    "body{margin:16px auto;padding:0 16px;max-width:44rem;font:15px/1.6 system-ui,sans-serif;color:#202020}",
    "h1{font-size:21px}h2{font-size:17px;margin:24px 0 6px}",
    "button,summary{font:inherit;color:inherit;cursor:pointer;overflow-wrap:anywhere}",
    "button{min-height:44px;padding:0 12px;border:0;border-radius:8px;background:#f4f4f4}",
    "button[aria-pressed=true]{font-weight:600;background:#e6e6e6}",
    "nav{display:flex;flex-wrap:wrap;gap:4px}",
    "details{padding:8px 0;border-bottom:1px solid #e3e3e3}",
    "summary{min-height:28px;padding:8px 0}",
    "details button{display:block;width:100%;margin:4px 0;text-align:left}",
    "dialog{border:1px solid #e3e3e3;border-radius:12px}",
    ":focus-visible{outline:2px solid #333;outline-offset:1px}",
  ].join("\n");
  document.head.append(style);

  const nav = make("nav");
  nav.setAttribute("aria-label", "폴더와 파일");
  const list = make("main");
  const sheet = make("dialog");
  sheet.setAttribute("aria-label", "선택한 저장본");
  const detail = make("p");
  const close = make("button", "닫기");
  close.addEventListener("click", () => sheet.close());
  sheet.addEventListener("close", () => (detail.textContent = ""));
  sheet.append(detail, close);
  document.body.append(make("h1", "작업 기록"), nav, list, sheet);

  const byId = new Map(rows.map((row) => [row.id, row]));
  // The row last focused in each scope, so returning to it restores focus.
  const lastFocused = new Map<string, number>();

  function describe(row: Observation, measured: boolean) {
    const change = measured ? row.comparison : undefined;
    if (change && "added" in change)
      return (
        `${change.added}자 추가` +
        (change.removed ? ` · ${change.removed}자 삭제` : "")
      );
    return row.kind === "save" ? "비교 자료 없음" : kinds[row.kind];
  }

  function show(scope: Scope, filter: HTMLButtonElement) {
    for (const other of nav.querySelectorAll("button"))
      other.setAttribute("aria-pressed", String(other === filter));
    list.replaceChildren();
    let focusAgain: HTMLButtonElement | undefined;
    for (const day of scope.days) {
      list.append(make("h2", day.day ?? "날짜 미정"));
      if (day.total)
        list.append(
          make(
            "p",
            `변경 파일 ${day.changedFiles}개 · 본문 ${day.total.added}자 추가 · ${day.total.removed}자 삭제`,
          ),
        );
      for (const group of day.groups) {
        const box = make("details");
        box.append(
          make(
            "summary",
            `${group.relative} · ${kinds[group.kind]} ${group.ids.length}건`,
          ),
        );
        box.addEventListener("toggle", () => {
          const id = lastFocused.get(scope.path);
          if (!box.open && id !== undefined && group.ids.includes(id))
            lastFocused.delete(scope.path);
        });
        for (const id of group.ids) {
          const row = byId.get(id)!;
          const entry = make(
            "button",
            `${row.at?.slice(11, 16) ?? "시간 미정"} · ${describe(row, !!group.total)}`,
          );
          entry.addEventListener("focus", () =>
            lastFocused.set(scope.path, id),
          );
          entry.addEventListener("click", () => {
            detail.textContent = `${row.relative} · ${entry.textContent}`;
            sheet.showModal();
          });
          box.append(entry);
          if (lastFocused.get(scope.path) === id) {
            box.open = true;
            focusAgain = entry;
          }
        }
        list.append(box);
      }
    }
    focusAgain?.focus();
  }

  for (const scope of scopes) {
    const filter = make("button", scope.path || "전체");
    filter.addEventListener("click", () => show(scope, filter));
    nav.append(filter);
  }
  nav.querySelector("button")?.click();
}
