import { t as localize } from "./i18n.js";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { clean, inLocation, type Project } from "./log";
import s from "./work.module.css";

type Page = { total: number; files: string[]; next: string | null };

// A cursor is a previously displayed relative path. Reject the entire reply
// before displaying a name or echoing a cursor outside the selected scope.
function validPage(
  page: Page,
  path: string,
  countOnly: boolean,
  after?: string,
) {
  if (
    !Number.isSafeInteger(page.total) ||
    page.total < 0 ||
    !Array.isArray(page.files) ||
    page.files.length > Math.min(3, page.total) ||
    (!countOnly && !after && page.total > 0 && !page.files.length)
  )
    return false;
  if (countOnly) return page.files.length === 0 && page.next === null;
  const names = new Set<string>();
  for (const file of page.files) {
    if (typeof file !== "string") return false;
    const relative = clean(file);
    if (
      /^[A-Za-z]:/.test(relative) ||
      relative.includes("\0") ||
      relative.split("/").some((p) => !p || p === "." || p === "..") ||
      !inLocation({ relative }, path) ||
      names.has(relative) ||
      relative === after
    )
      return false;
    names.add(relative);
  }
  return (
    page.next === null ||
    (page.files.length === 3 && page.next === page.files.at(-1))
  );
}

export function Pending({
  project,
  path,
  returnToLog,
}: {
  project: Project;
  path: string;
  returnToLog: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const focused = useRef(false);
  const [opened, open] = useState(false);
  const [total, count] = useState(0);
  const [page, show] = useState<Page>();
  const [after, seek] = useState<string>();
  const [error, fail] = useState(false);
  const [retry, refresh] = useState(0);
  const active = project.pending > 0;
  const visibleTotal = active ? (path ? total : project.pending) : 0;
  const visible = visibleTotal > 0 || (active && error);
  const reset = (cursor?: string) => {
    seek(cursor);
    show(undefined);
  };
  useLayoutEffect(() => {
    if (!visible && !opened && focused.current) {
      focused.current = false;
      returnToLog();
    }
  }, [visible, opened, returnToLog]);
  useLayoutEffect(() => {
    if (opened) {
      dialog.current?.showModal();
      close.current?.focus({ preventScroll: true });
    }
  }, [opened]);
  // The root count comes from the state snapshot. Only a filter or an open
  // dialog needs IPC. Request names only while the dialog is open.
  useEffect(() => {
    let stale = false;
    if (!active) {
      count(0);
      show(undefined);
      seek(undefined);
      fail(false);
      return;
    }
    if (!opened && !path) return;
    let timer: number | undefined;
    async function poll() {
      try {
        const result = await invoke<Page>("pending_page", {
          id: project.id,
          path,
          countOnly: !opened,
          after,
        });
        if (stale) return;
        if (!validPage(result, path, !opened, after))
          throw Error("invalid page");
        count(result.total);
        fail(false);
        if (after && !result.files.length) {
          reset();
          return;
        }
        if (opened) show(result);
        timer = window.setTimeout(poll, 1000);
      } catch {
        if (stale) return;
        show(undefined);
        fail(true);
      }
    }
    void poll();
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [project.id, active, path, opened, after, retry]);
  const again = () => refresh((n) => n + 1);
  const done = !active || page?.total === 0;
  useLayoutEffect(() => {
    if (opened && (done || error) && document.activeElement === document.body)
      close.current?.focus({ preventScroll: true });
  }, [opened, done, error]);
  const first = () => {
    if (after) reset();
  };
  return (
    <>
      {visible && (
        <button
          ref={trigger}
          aria-haspopup={error ? undefined : "dialog"}
          onFocus={() => {
            focused.current = true;
          }}
          onBlur={() => {
            focused.current = false;
          }}
          onClick={error ? again : () => open(true)}
        >
          {error
            ? localize("pending.recheckQueue")
            : localize("pending.analyzing") +
              visibleTotal +
              localize("affix.records")}
        </button>
      )}
      <dialog
        className={s.queue}
        ref={dialog}
        aria-label={localize("pending.analysisQueue")}
        onClose={() => {
          open(false);
          reset();
          if (!path) fail(false);
          if (trigger.current) trigger.current.focus({ preventScroll: true });
          else returnToLog();
        }}
      >
        <h2>{localize("pending.analysisQueue")}</h2>
        {opened &&
          (done ? (
            <p role="status">{localize("pending.noFilesQueued")}</p>
          ) : error ? (
            <>
              <p role="alert">{localize("pending.queueUnavailable")}</p>
              <button
                onClick={() => {
                  close.current?.focus();
                  again();
                }}
              >
                {localize("pending.recheckQueue")}
              </button>
            </>
          ) : !page ? (
            <p role="status">{localize("pending.checkingQueue")}</p>
          ) : (
            <>
              <p>
                {localize("pending.analyzing2")} {page.total}
                {localize("affix.records")}
              </p>
              <ul tabIndex={0} aria-label={localize("pending.filesToAnalyze")}>
                {page.files.map((file) => (
                  <li key={file}>{clean(file)}</li>
                ))}
              </ul>
            </>
          ))}
        <div>
          <button aria-disabled={!after} onClick={first}>
            {localize("pending.first")}
          </button>
          <button
            aria-disabled={!page?.next}
            onClick={() => page?.next && reset(page.next)}
          >
            {localize("pending.next")}
          </button>
          <button ref={close} onClick={() => dialog.current?.close()}>
            {localize("pending.close")}
          </button>
        </div>
      </dialog>
    </>
  );
}
