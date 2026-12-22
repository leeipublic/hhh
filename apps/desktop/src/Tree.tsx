import { t as localize } from "./i18n.js";
import { useEffect, useState, useMemo, useLayoutEffect, useRef } from "react";
import { currentPath, pastPaths, validLocation, type Project } from "./log";
import { invoke } from "@tauri-apps/api/core";
import { Icon } from "./Icons";
import { useSlots } from "./slots";
import s from "./work.module.css";

const pageSize = 64;
// Folding is for discovery and disambiguation only. Selection uses the
// original host-provided path, including its spelling and normalization.
const searchable = (s: string) => s.normalize("NFC").toLowerCase();
type Branch = Map<string, Branch>;
type Node = {
  path: string;
  name: string;
  depth: number;
  folder: boolean;
  label: string;
};
function index(rows: Project["rows"], past: boolean) {
  const root: Branch = new Map();
  const names = new Map<string, number>();
  for (const row of rows) {
    for (const path of past ? pastPaths(row) : [currentPath(row)]) {
      if (!validLocation(path)) continue;
      let node = root;
      for (const name of path.split("/")) {
        if (!node.has(name)) {
          node.set(name, new Map());
          names.set(searchable(name), (names.get(searchable(name)) ?? 0) + 1);
        }
        node = node.get(name)!;
      }
    }
  }
  const items: Node[] = [];
  const visit = (children: Branch, prefix: string, depth: number) => {
    for (const [name, branch] of [...children].sort(
      ([a], [b]) => a.localeCompare(b) || (a < b ? -1 : a > b ? 1 : 0),
    )) {
      const path = prefix ? prefix + "/" + name : name;
      items.push({
        path,
        name,
        folder: !!branch.size,
        depth,
        label: names.get(searchable(name))! > 1 ? path : name,
      });
      if (branch.size) visit(branch, path, depth + 1);
    }
  };
  visit(root, "", 0);
  return items;
}

function Locations({
  nodes,
  selected,
  title,
  onSelect,
}: {
  nodes: Node[];
  selected: string;
  title: string;
  onSelect: (path: string) => void;
}) {
  const [closed, collapse] = useState<Set<string>>(new Set());
  const [query, type] = useState("");
  const match = searchable(query.trim());
  const visible = useMemo(() => {
    if (match)
      return nodes.filter((node) => searchable(node.path).includes(match));
    let hiddenBelow = Infinity;
    return nodes.filter((item) => {
      if (item.depth > hiddenBelow) return false;
      hiddenBelow = closed.has(item.path) ? item.depth : Infinity;
      return true;
    });
  }, [nodes, closed, match]);
  const [page, seek] = useState<number>();
  useEffect(() => {
    seek(undefined);
    if (!selected) return;
    type((q) => (searchable(selected).includes(searchable(q.trim())) ? q : ""));
    collapse(
      (previous) =>
        new Set([...previous].filter((p) => !selected.startsWith(p + "/"))),
    );
  }, [selected]);
  const pages = Math.ceil(visible.length / pageSize);
  const selectedPage = selected
    ? Math.floor(visible.findIndex((n) => n.path === selected) / pageSize)
    : 0;
  const active = Math.max(0, Math.min(page ?? selectedPage, pages - 1));
  const start = active * pageSize;
  const group = useRef<HTMLDivElement>(null);
  const focused = useRef<HTMLElement | null>(null);
  // A background move may remove the pager, search box or focused file.
  // Keep focus within the same list without overriding external navigation.
  useLayoutEffect(() => {
    const button = focused.current;
    if (
      !button ||
      button.isConnected ||
      document.activeElement !== document.body
    )
      return;
    const root = group.current!;
    const target =
      root.querySelector<HTMLElement>('[aria-current="true"]') ??
      root.querySelector<HTMLElement>("li button[title]") ??
      root.querySelector<HTMLElement>("input") ??
      root;
    target.focus();
  }, [nodes, active]);

  return (
    <div
      role="group"
      aria-label={title}
      tabIndex={-1}
      ref={group}
      onFocusCapture={(e) => {
        focused.current = e.target;
      }}
      onBlurCapture={(e) => {
        if (e.relatedTarget) focused.current = null;
      }}
    >
      {(nodes.length > pageSize || query) && (
        <input
          className={s.search}
          type="search"
          placeholder={localize("tree.searchFilesOrFolders")}
          aria-label={title + localize("tree.search")}
          value={query}
          onChange={(e) => {
            type(e.target.value);
            seek(undefined);
          }}
          onKeyDown={(e) => {
            if (e.key === "Escape" && query) {
              e.preventDefault();
              e.stopPropagation();
              type("");
              seek(undefined);
            }
          }}
        />
      )}
      {match && (
        <span role="status" className={s.resultCount}>
          {localize("tree.searchResults")} {visible.length}
          {localize("affix.items")}
        </span>
      )}
      {pages > 1 && (
        <div className={s.pager}>
          <button
            aria-label={localize("tree.previousLocationsPage")}
            aria-disabled={!active}
            onClick={() => active > 0 && seek(active - 1)}
          >
            {localize("tree.previous")}
          </button>
          <span aria-live="polite" aria-atomic="true">
            {active + 1} / {pages}
          </span>
          <button
            aria-label={localize("tree.nextLocation")}
            aria-disabled={active + 1 >= pages}
            onClick={() => active + 1 < pages && seek(active + 1)}
          >
            {localize("tree.next")}
          </button>
        </div>
      )}
      <ul>
        {visible
          .slice(start, start + pageSize)
          .map(({ name, path, depth, folder, label }, i) => {
            const open = !closed.has(path);
            return (
              <li
                key={path}
                aria-posinset={start + i + 1}
                aria-setsize={visible.length}
                data-depth={match ? 0 : Math.min(depth, 3)}
              >
                <div className={s.node} data-current={selected === path}>
                  {folder && !match && (
                    <button
                      className={s.twist}
                      aria-expanded={open}
                      aria-label={
                        label +
                        (open
                          ? localize("tree.collapse")
                          : localize("tree.expand"))
                      }
                      onClick={() => {
                        const next = new Set(closed);
                        if (!next.delete(path)) next.add(path);
                        collapse(next);
                      }}
                    >
                      <Icon name="arrow" />
                    </button>
                  )}
                  <button
                    title={path}
                    aria-label={match ? path : label}
                    aria-current={selected === path ? "true" : undefined}
                    onClick={() => {
                      seek(undefined);
                      onSelect(path);
                    }}
                  >
                    <Icon name={folder ? "folder" : "doc"} />
                    <span>
                      {(match || label !== name) && depth > 0 && (
                        <small>{path.slice(0, -name.length)}</small>
                      )}
                      <span>{name}</span>
                    </span>
                  </button>
                </div>
              </li>
            );
          })}
      </ul>
    </div>
  );
}

type Entry = { name: string; folder: boolean; supported: boolean };
type Page = { entries: Entry[]; more: boolean };
type BrowserProps = {
  refresh: number;
  project: Project;
  selected: string;
  folder: string;
  onSelect: (path: string) => void;
  recorded: Set<string>;
};
function Branch({
  entry,
  path,
  ...props
}: BrowserProps & { entry: Entry; path: string }) {
  const [open, toggle] = useState(props.selected.startsWith(path + "/"));
  return (
    <>
      <div className="branchLine">
        <button
          aria-label={
            entry.name +
            (open ? localize("tree.collapse") : localize("tree.expand"))
          }
          aria-expanded={open}
          onClick={() => toggle(!open)}
        >
          <Icon name={open ? "down" : "arrow"} />
        </button>
        <button
          className="branch"
          aria-current={props.selected === path || undefined}
          onClick={() => {
            toggle(true);
            props.onSelect(path);
          }}
        >
          <Icon name="folder" />
          {entry.name}
        </button>
      </div>
      {open && <Directory {...props} folder={path} />}
    </>
  );
}
function Directory(props: BrowserProps) {
  const { project, folder, selected, onSelect, recorded } = props;
  const [limit, more] = useState(1),
    [retry, again] = useState(0);
  const [page, set] = useState<Page>(),
    [error, fail] = useState(false),
    [busy, wait] = useState(false);
  const id = project.id,
    revision = project.scopeRevision;
  useEffect(() => {
    let cancelled = false;
    wait(true);
    fail(false);
    async function load() {
      const entries: Entry[] = [];
      const order = new Map(
        project.rows.map((row, i) => [currentPath(row), i + 1]),
      );
      const rank = (e: Entry) =>
        order.get(folder ? folder + "/" + e.name : e.name) ?? 0;
      for (let i = 0; i < limit && !cancelled; i++) {
        const next = await invoke<Page>("project_files", {
          id,
          revision,
          folder,
          offset: i * 100,
        });
        entries.push(...next.entries);
        if (!next.more || i + 1 === limit) {
          if (!cancelled)
            set({
              entries: [
                ...new Map(entries.map((e) => [e.name, e])).values(),
              ].sort(
                (a, b) =>
                  Number(b.folder) - Number(a.folder) ||
                  rank(b) - rank(a) ||
                  Number(b.supported) - Number(a.supported) ||
                  a.name.localeCompare(b.name),
              ),
              more: next.more,
            });
          break;
        }
      }
    }
    load()
      .catch(() => {
        if (!cancelled) {
          set(undefined);
          fail(true);
        }
      })
      .finally(() => {
        if (!cancelled) wait(false);
      });
    return () => {
      cancelled = true;
    };
  }, [id, revision, folder, limit, retry, project.rows.length, props.refresh]);
  return (
    <div className={folder ? "nested" : "indent"}>
      {error && (
        <button onClick={() => again(retry + 1)}>
          {localize("tree.cannotOpenFolderRetry")}
        </button>
      )}
      {busy && <small>{localize("tree.checkingFolder")}</small>}
      {page?.entries.length === 0 && (
        <small>{localize("tree.noFilesToShow")}</small>
      )}
      {page?.entries.map((entry) => {
        const path = folder ? folder + "/" + entry.name : entry.name;
        return entry.folder ? (
          <Branch key={path} {...props} entry={entry} path={path} />
        ) : (
          <button
            key={path}
            className="file"
            aria-label={entry.name}
            aria-description={
              recorded.has(path) ? localize("tree.recorded") : undefined
            }
            aria-current={path === selected || undefined}
            onClick={() => onSelect(path)}
          >
            <Icon name="doc" />
            <span>{entry.name}</span>
            {recorded.has(path) ? (
              <small
                className="recordedMark"
                title={localize("tree.recorded")}
                aria-hidden="true"
              >
                <Icon name="history" />
              </small>
            ) : (
              <small>
                {entry.supported
                  ? localize("tree.supported")
                  : localize("tree.unsupported")}
              </small>
            )}
          </button>
        );
      })}
      {page?.more && (
        <button disabled={busy} onClick={() => more(limit + 1)}>
          {localize("tree.showMore")}
        </button>
      )}
    </div>
  );
}
export function Tree({
  tick,
  signal,
  state,
  refresh,
  project,
  active,
  past,
  selected,
  onSelect,
}: {
  tick?: React.ReactNode;
  signal?: React.ReactNode;
  state?: React.ReactNode;
  project: Project;
  refresh: number;
  active: boolean;
  past: boolean;
  selected: string;
  onSelect: (path: string, past?: boolean) => void;
}) {
  const [open, expand] = useState(active);
  useEffect(() => expand(active), [active]);
  const [current, prior] = useMemo(
    () =>
      open ? [index(project.rows, false), index(project.rows, true)] : [[], []],
    [project.rows, open],
  );
  const recorded = useMemo(
    () => new Set(project.rows.map(currentPath)),
    [project.rows],
  );
  const disk = project.scopeRevision !== undefined;
  const badge = useSlots().projectBadge?.(project.id);
  return (
    <div>
      <div className="folder row" data-selected={active}>
        {tick ? (
          <label className="selectRow" title={project.name}>
            {tick}
            <Icon name="folder" />
            <span>{project.name}</span>
          </label>
        ) : (
          <>
            <button
              aria-expanded={open}
              aria-label={
                project.name +
                (open ? localize("tree.collapse") : localize("tree.expand"))
              }
              onClick={() => expand(!open)}
            >
              <Icon name={open ? "down" : "arrow"} />
            </button>
            <button
              className="name"
              aria-label={project.name}
              aria-description={
                project.tracking ? localize("tree.recording") : undefined
              }
              title={project.name}
              aria-current={active && !selected ? "true" : undefined}
              onClick={() => {
                expand(true);
                onSelect("");
              }}
            >
              <Icon name="folder" />
              <span>{project.name}</span>
            </button>
          </>
        )}
        {badge}
        {signal}
      </div>
      {state}
      {open && (
        <div hidden={!!tick}>
          {disk && (
            <Directory
              key={project.scopeRevision}
              folder=""
              {...{ project, selected, onSelect, recorded, refresh }}
            />
          )}
          <details
            className="folderHistory"
            open={disk ? undefined : true}
            hidden={disk && !current.length && !prior.length}
          >
            <summary>
              {disk
                ? localize("tree.showRecordedItemsOnly")
                : localize("tree.recordedLocations")}
            </summary>
            {!!prior.length && <h2>{localize("tree.currentLocation")}</h2>}
            <Locations
              title={localize("tree.currentLocation")}
              nodes={current}
              selected={active && !past ? selected : ""}
              onSelect={(p) => onSelect(p, false)}
            />
            {!!prior.length && (
              <>
                <h2>{localize("tree.previousLocation")}</h2>
                <Locations
                  title={localize("tree.previousLocation")}
                  nodes={prior}
                  selected={active && past ? selected : ""}
                  onSelect={(p) => onSelect(p, true)}
                />
              </>
            )}
          </details>
        </div>
      )}
    </div>
  );
}
