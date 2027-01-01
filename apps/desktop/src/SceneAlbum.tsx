import { t as localize } from "./i18n.js";
import { useCallback } from "react";
import type { Panel } from "./ProjectPanel";
import type { LocalAlbum } from "./activityRange";
import { WindowImages } from "./WindowImages";
import { Evidence } from "./Evidence";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { suggest, type Frame, type Draft } from "./story";
import styles from "./album.module.css";
import { useSceneError, useText, type SceneStep } from "./slots";

type Album = { items: Frame[]; enabled: boolean; warning: string | null };
const picture = (data: string) => "data:image/png;base64," + data;
const sources: () => Record<string, string> = () => ({
  observed: localize("sceneAlbum.saveDetected"),
  rescan: localize("sceneAlbum.recheck"),
  attached: localize("sceneAlbum.attachedManually"),
});
const api = <T,>(id: string, op: string, extra: object = {}) =>
  invoke<T>("scene_action", { id, input: { op, ...extra } });
export function ImageView({
  id,
  scene,
  report,
}: {
  id: string;
  scene: number;
  report?: (id: number, bad: boolean) => void;
}) {
  const [src, set] = useState("");
  useEffect(() => {
    let mounted = true;
    void api<string>(id, "image", { scene })
      .then((data) => {
        if (mounted) set(picture(data));
      })
      .catch(() => {
        if (mounted) {
          set("error");
          report?.(scene, true);
        }
      });
    return () => {
      mounted = false;
    };
  }, [id, scene, report]);
  return src && src !== "error" ? (
    <img
      src={src}
      onLoad={() => report?.(scene, false)}
      onError={() => {
        set("error");
        report?.(scene, true);
      }}
      alt={localize("sceneAlbum.scene") + scene}
    />
  ) : (
    <span>
      {src
        ? localize("sceneAlbum.scene") +
          scene +
          localize("sceneAlbum.couldNotBeLoaded")
        : localize("sceneAlbum.loading")}
    </span>
  );
}
async function shrink(file: File) {
  if (
    !["image/png", "image/jpeg"].includes(file.type) ||
    file.size > 32 * 1024 * 1024
  )
    throw Error();
  const bitmap = await createImageBitmap(file);
  try {
    const canvas = document.createElement("canvas");
    const scale = Math.min(1, 768 / Math.max(bitmap.width, bitmap.height));
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    const ctx = canvas.getContext("2d");
    if (!ctx) throw Error();
    ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    return canvas.toDataURL("image/png").split(",")[1];
  } finally {
    bitmap.close();
  }
}
type Failure = (error: unknown, step: SceneStep) => string | undefined;
/**
 * Loads the album, or gives the text for a failed load: a code's text for the
 * load step, else general text.
 */
export async function loadAlbum<T>(
  list: () => Promise<T>,
  failure: Failure,
): Promise<{ album: T } | { error: string }> {
  try {
    return { album: await list() };
  } catch (e) {
    return {
      error:
        failure(e, "load") ??
        localize("sceneAlbum.couldNotInitializeSceneStorageTryAgain"),
    };
  }
}
/**
 * Runs an action on the album; "" when it worked, else the text for a failed
 * action: a code's text for the action step, else general text.
 */
export async function albumAction(
  task: () => Promise<void>,
  failure: Failure,
  wording: ReturnType<typeof useText>,
) {
  try {
    await task();
    return "";
  } catch (e) {
    return failure(e, "action") ?? wording("album.fallback");
  }
}
export function SceneAlbum({
  choices,
  editChoices,
  panel,
  id,
  rows,
  onLink,
}: {
  choices?: boolean;
  editChoices?: (focus: "files") => void;
  panel?: Panel;
  onLink: (album?: LocalAlbum) => void;
  id: string;
  rows: number;
}) {
  const failure = useSceneError();
  const wording = useText();
  const [album, set] = useState<Album>();
  const [loadError, setLoadError] = useState("");
  const [attempt, retry] = useState(0);
  const [open, expand] = useState(!!panel),
    [editing, edit] = useState(false);
  const [draft, update] = useState<Draft[]>([]),
    [cover, choose] = useState(0),
    [pair, compare] = useState<number[]>([]);
  const [limit, more] = useState(12),
    [busy, wait] = useState(false),
    [message, say] = useState("");
  const sequence = useRef(0);
  const [arrange, organize] = useState(false);
  const [focus, select] = useState<number>();
  const [failed, changeFailed] = useState<number[]>([]);
  const [reload, retryImage] = useState(0);
  const attachment = useRef<HTMLInputElement>(null);
  const selected = draft.some((d) => d.id === focus) ? focus : draft[0]?.id;
  const flag = useCallback((scene: number, bad: boolean) => {
    changeFailed((prev) =>
      bad
        ? prev.includes(scene)
          ? prev
          : [...prev, scene]
        : prev.includes(scene)
          ? prev.filter((id) => id !== scene)
          : prev,
    );
  }, []);
  const draftRef = panel?.hasDraft;
  useEffect(() => {
    if (!draftRef) return;
    draftRef.current = draft.length > 0;
    const warn = (e: BeforeUnloadEvent) => {
      if (draft.length) {
        e.preventDefault();
        e.returnValue = true;
      }
    };
    window.addEventListener("beforeunload", warn);
    return () => {
      draftRef.current = false;
      window.removeEventListener("beforeunload", warn);
    };
  }, [draft.length, draftRef]);
  const movePanel = useRef(panel);
  useEffect(() => {
    movePanel.current = panel;
  }, [panel]);
  const items = album?.items ?? [];
  useEffect(() => {
    let alive = true;
    const seq = ++sequence.current;
    void loadAlbum(() => api<Album>(id, "list"), failure).then((result) => {
      if (!alive || seq !== sequence.current) return;
      if ("error" in result) setLoadError(result.error);
      else if (result.album?.items) {
        set(result.album);
        setLoadError("");
      }
    });
    return () => {
      alive = false;
    };
  }, [id, rows, attempt]);
  const [requested, reveal] = useState<number>();
  const strip = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!album) return;
    onLink({
      project: id,
      enabled: album.enabled,
      items: album.items,
      favorite: (scene) => void run(() => local("favorite", scene)),
      open: (scene) => {
        const index = album.items.findIndex((item) => item.id === scene);
        if (index < 0) return;
        more((n) => Math.max(n, album.items.length - index));
        expand(true);
        movePanel.current?.move({ screen: "scenes" });
        edit(false);
        reveal(scene);
      },
    });
    return () => onLink(undefined);
  }, [album, id, busy, onLink]);
  useEffect(() => {
    if (requested === undefined || !open) return;
    const focus = strip.current?.querySelector<HTMLButtonElement>(
      '[data-scene="' + requested + '"]',
    );
    focus?.focus();
    focus?.scrollIntoView({ block: "nearest", inline: "nearest" });
    reveal(undefined);
  }, [requested, open]);
  async function run(task: () => Promise<void>) {
    if (busy) return;
    wait(true);
    say("");
    try {
      say(await albumAction(task, failure, wording));
    } finally {
      wait(false);
    }
  }
  async function local(op: string, scene?: number, file?: File) {
    ++sequence.current;
    const result = await api<Album>(id, op, {
      scene,
      picture: file ? await shrink(file) : undefined,
    });
    set(result);
    if (op === "delete") {
      remove(scene!);
    }
  }
  function remove(scene: number) {
    if (draft.length === 1 && draft[0].id === scene) organize(false);
    update(draft.filter((d) => d.id !== scene));
    if (cover === scene) choose(0);
    compare(pair.filter((v) => v !== scene));
  }
  function move(i: number, by: number) {
    const copy = [...draft];
    copy.splice(i + by, 0, ...copy.splice(i, 1));
    update(copy);
  }
  function start() {
    edit(true);
    expand(true);
    organize(false);
    if (!draft.length) update(suggest(items));
  }
  if (panel && panel.view.screen !== "scenes") return null;
  if (loadError)
    return (
      <section className={styles.album} role="status">
        <small>{loadError}</small>{" "}
        <button onClick={() => retry((n) => n + 1)}>
          {localize("sceneAlbum.reloadScenes")}
        </button>
      </section>
    );
  if (!album)
    return <p role="status">{localize("sceneAlbum.loadingScenes")}</p>;
  const visible = items.slice(-limit).reverse();
  return (
    <section
      className={styles.album}
      aria-label={localize("sceneAlbum.myCreativeProcess")}
      data-open={open}
    >
      {!panel && (
        <div className={styles.head}>
          <button aria-expanded={open} onClick={() => expand(!open)}>
            {open
              ? localize("sceneAlbum.collapse")
              : localize("sceneAlbum.myScenes")}{" "}
            · {items.length}
          </button>
          {!open &&
            items.slice(-3).map((s) => (
              <button
                className={styles.thumb}
                key={s.id}
                onClick={() => expand(true)}
              >
                <ImageView id={id} scene={s.id} />
              </button>
            ))}
          <small>
            {album.enabled
              ? localize("sceneAlbum.storedLocally")
              : localize("sceneAlbum.autoSaveOff")}
          </small>
          {!open && items.length > 0 && (
            <button onClick={start}>
              {localize("sceneAlbum.createAStory")}
            </button>
          )}
        </div>
      )}
      {open && (
        <fieldset disabled={busy}>
          {!editing && (
            <>
              {choices ? (
                <>
                  <button
                    disabled={!editChoices}
                    onClick={() => editChoices?.("files")}
                  >
                    {localize("recordStart.files")} ·{" "}
                    {localize("recordStart.edit")}
                  </button>
                  {panel?.view.screen === "scenes" && (
                    <WindowImages project={id} />
                  )}
                </>
              ) : (
                <details
                  className={styles.options}
                  open={panel?.previous?.screen === "record"}
                >
                  <summary>
                    {localize("sceneAlbum.keepProgressImages")}{" "}
                    {album.enabled
                      ? localize("sceneAlbum.on")
                      : localize("sceneAlbum.off")}
                  </summary>
                  <label>
                    <input
                      type="checkbox"
                      checked={album.enabled}
                      onChange={() =>
                        run(() => local(album.enabled ? "stop" : "start"))
                      }
                    />{" "}
                    {localize(
                      "sceneAlbum.encryptAndKeepIntermediateImagesFromThis",
                    )}
                  </label>
                  <p>
                    {localize(
                      "sceneAlbum.appliesToSavesDetectedWhileRecordingThis",
                    )}
                  </p>
                </details>
              )}
              {items.length > 0 && (
                <Evidence key={items.length} id={id} items={items} />
              )}
            </>
          )}
          {album.warning && (
            <p role="alert">
              {localize("sceneAlbum.someImagesCouldNotBeReadYou")}
            </p>
          )}
          <div className={styles.head}>
            {!editing && (
              <button onClick={() => attachment.current?.click()}>
                {localize("sceneAlbum.addImage")}
              </button>
            )}
            <input
              ref={attachment}
              hidden
              aria-label={localize("sceneAlbum.attachPNGOrJPEG")}
              type="file"
              accept="image/jpeg,image/png"
              onChange={(e) => {
                const file = e.target.files?.[0];
                if (file) void run(() => local("attach", undefined, file));
                e.target.value = "";
              }}
            />
            {items.length > 0 && (
              <>
                <button
                  className={!editing ? styles.primary : undefined}
                  onClick={
                    editing
                      ? () => {
                          if (arrange) organize(false);
                          else edit(false);
                        }
                      : start
                  }
                >
                  {editing
                    ? arrange
                      ? localize("sceneAlbum.backToSelection")
                      : localize("sceneAlbum.backToScenes")
                    : draft.length
                      ? localize("sceneAlbum.continueDraft")
                      : localize("sceneAlbum.createAStory")}
                </button>
                <small>
                  {editing
                    ? draft.length + localize("sceneAlbum.selectedUpTo12")
                    : localize("sceneAlbum.selectTwoScenesToCompareThemSide")}
                </small>
              </>
            )}
          </div>
          {editing && !arrange && (
            <div className={styles.head}>
              <button
                className={styles.primary}
                disabled={!draft.length}
                onClick={() => organize(true)}
              >
                {localize("sceneAlbum.editSelectedScenes")}
              </button>
            </div>
          )}
          <div hidden={editing && arrange} ref={strip} className={styles.strip}>
            {visible.map((s) => (
              <article key={s.id}>
                <button
                  className={styles.image}
                  key={reload}
                  data-scene={s.id}
                  aria-pressed={
                    editing
                      ? draft.some((d) => d.id === s.id)
                      : pair.includes(s.id)
                  }
                  disabled={
                    editing &&
                    draft.length >= 12 &&
                    !draft.some((d) => d.id === s.id)
                  }
                  onClick={() =>
                    editing
                      ? draft.some((d) => d.id === s.id)
                        ? remove(s.id)
                        : (select(s.id),
                          update([
                            ...draft,
                            { id: s.id, note: "", date: false },
                          ]))
                      : compare(
                          pair.includes(s.id)
                            ? pair.filter((i) => i !== s.id)
                            : [...pair.slice(-1), s.id],
                        )
                  }
                >
                  <ImageView id={id} scene={s.id} report={flag} />
                  {editing && draft.some((d) => d.id === s.id) && (
                    <b>{draft.findIndex((d) => d.id === s.id) + 1}</b>
                  )}
                </button>
                <p>
                  {s.date} · {sources()[s.source]}
                </p>
                {!editing && (
                  <details>
                    <summary>{localize("sceneAlbum.manage")}</summary>
                    <button
                      aria-pressed={s.favorite}
                      onClick={() => run(() => local("favorite", s.id))}
                    >
                      {s.favorite ? "★" : "☆"} {localize("sceneAlbum.favorite")}
                    </button>
                    <button
                      onClick={() => {
                        if (window.confirm(wording("album.delete")))
                          void run(() => local("delete", s.id));
                      }}
                    >
                      {localize("sceneAlbum.delete")}
                    </button>
                  </details>
                )}
              </article>
            ))}
          </div>
          {!(editing && arrange) && limit < items.length && (
            <button onClick={() => more(limit + 12)}>
              {localize("sceneAlbum.showEarlierScenes")}
            </button>
          )}
          {!editing && pair.length === 2 && (
            <div className={styles.pair}>
              {pair.map((scene) => (
                <ImageView key={scene} id={id} scene={scene} />
              ))}
            </div>
          )}
          {editing && arrange && (
            <>
              <h2>
                {localize("sceneAlbum.story")} {draft.length}
                {localize("affix.images")}
              </h2>
              <div className={styles.head}>
                {draft.map((d, i) => (
                  <button
                    key={d.id}
                    aria-pressed={d.id === selected}
                    onClick={() => select(d.id)}
                  >
                    {i + 1} {localize("sceneAlbum.scene2")} {d.id}
                    {failed.includes(d.id) ? " !" : ""}
                  </button>
                ))}
              </div>
              {draft
                .filter((d) => failed.includes(d.id))
                .map((d) => (
                  <div role="alert" key={d.id}>
                    {localize("sceneAlbum.scene3")} {d.id}
                    {localize("sceneAlbum.couldNotBeLoaded2")}
                    <button
                      onClick={() => {
                        select(d.id);
                        retryImage((n) => n + 1);
                      }}
                    >
                      {localize("sceneAlbum.retry")}
                    </button>
                    <button onClick={() => remove(d.id)}>
                      {localize("sceneAlbum.removeFromDraft")}
                    </button>
                  </div>
                ))}
              {draft.map(
                (d, i) =>
                  d.id === selected && (
                    <div className={styles.row} key={d.id}>
                      <ImageView
                        key={reload}
                        id={id}
                        scene={d.id}
                        report={flag}
                      />
                      <div>
                        <input
                          aria-label={
                            localize("sceneAlbum.scene") +
                            (i + 1) +
                            localize("sceneAlbum.description")
                          }
                          maxLength={500}
                          placeholder={localize(
                            "sceneAlbum.whatWereYouConsideringOptional",
                          )}
                          value={d.note}
                          onChange={(e) =>
                            update(
                              draft.map((x) =>
                                x === d ? { ...x, note: e.target.value } : x,
                              ),
                            )
                          }
                        />
                        <label>
                          <input
                            type="checkbox"
                            checked={d.date}
                            onChange={() =>
                              update(
                                draft.map((x) =>
                                  x === d ? { ...x, date: !x.date } : x,
                                ),
                              )
                            }
                          />
                          {localize("sceneAlbum.includeRecordDate")}
                        </label>
                        <button
                          aria-pressed={
                            cover ? cover === d.id : i === draft.length - 1
                          }
                          onClick={() => choose(d.id)}
                        >
                          {localize("sceneAlbum.cover")}
                        </button>
                        <button disabled={!i} onClick={() => move(i, -1)}>
                          {localize("sceneAlbum.moveEarlier")}
                        </button>
                        <button
                          disabled={i === draft.length - 1}
                          onClick={() => move(i, 1)}
                        >
                          {localize("sceneAlbum.moveLater")}
                        </button>
                        <button onClick={() => remove(d.id)}>
                          {localize("sceneAlbum.removeFromDraft")}
                        </button>
                      </div>
                    </div>
                  ),
              )}
              <p>{localize("sceneAlbum.thisDraftIsLostIfYouQuit")}</p>
            </>
          )}
        </fieldset>
      )}
      {message && <p role="status">{message}</p>}
    </section>
  );
}
