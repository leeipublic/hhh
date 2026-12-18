import { tr } from "./i18n.js";
import { useCallback } from "react";
import type { Panel } from "./ProjectPanel";
import type { LocalAlbum } from "./activityRange";
import { Evidence } from "./Evidence";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { suggest, type Frame, type Draft } from "./story";
import styles from "./album.module.css";
import { useSceneError, useText, type SceneStep } from "./slots";

type Album = { items: Frame[]; enabled: boolean; warning: string | null };
const picture = (data: string) => "data:image/png;base64," + data;
const sources: () => Record<string, string> = () => ({
  observed: tr("저장 관측", "Save detected"),
  rescan: tr("다시 확인", "Recheck"),
  attached: tr("직접 첨부", "Attached manually"),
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
      alt={tr("장면 ", "Scene ") + scene}
    />
  ) : (
    <span>
      {src
        ? tr("장면 ", "Scene ") +
          scene +
          tr(" 읽기 실패", " could not be loaded")
        : tr("불러오는 중", "Loading")}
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
        tr(
          "장면 저장소 초기화에 실패했습니다. 잠시 후 다시 시도하세요.",
          "Could not initialize scene storage. Try again shortly.",
        ),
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
    return (
      failure(e, "action") ??
      wording(
        "album.fallback",
        "처리하지 못했습니다. 파일 형식과 저장 공간을 확인하세요.",
        "Could not process. Check file type and storage.",
      )
    );
  }
}
export function SceneAlbum({
  panel,
  id,
  rows,
  onLink,
}: {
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
          {tr("장면 다시 불러오기", "Reload scenes")}
        </button>
      </section>
    );
  if (!album)
    return <p role="status">{tr("장면 불러오는 중…", "Loading scenes…")}</p>;
  const visible = items.slice(-limit).reverse();
  return (
    <section
      className={styles.album}
      aria-label={tr("나의 창작 장면", "My creative process")}
      data-open={open}
    >
      {!panel && (
        <div className={styles.head}>
          <button aria-expanded={open} onClick={() => expand(!open)}>
            {open ? tr("접기", "Collapse") : tr("내 장면", "My scenes")} ·{" "}
            {items.length}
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
              ? tr("기기에만 보관 중", "Stored locally")
              : tr("자동 보관 꺼짐", "Auto-save off")}
          </small>
          {!open && items.length > 0 && (
            <button onClick={start}>
              {tr("작품 이야기 만들기", "Create a story")}
            </button>
          )}
        </div>
      )}
      {open && (
        <fieldset disabled={busy}>
          {!editing && (
            <>
              <details
                className={styles.options}
                open={panel?.previous?.screen === "record"}
              >
                <summary>
                  {tr("중간 이미지 보관 ·", "Keep progress images ·")}{" "}
                  {album.enabled ? tr("켜짐", "On") : tr("꺼짐", "Off")}
                </summary>
                <label>
                  <input
                    type="checkbox"
                    checked={album.enabled}
                    onChange={() =>
                      run(() => local(album.enabled ? "stop" : "start"))
                    }
                  />{" "}
                  {tr(
                    "이 작품 폴더의 중간 이미지도 이 기기에 암호화해 보관",
                    "Encrypt and keep intermediate images from this folder on this device",
                  )}
                </label>
                <p>
                  {tr(
                    "폴더 기록 중 확인한 저장본부터 적용됩니다. KRA 및 일부 무압축 PSD는 시험 지원합니다. 켜기 전 장면은 복구되지 않으며 꺼도 이전 장면은 남습니다.",
                    "Applies to saves detected while recording this folder. Support for KRA and some uncompressed PSD files is experimental. Earlier scenes cannot be recovered. Turning this off keeps existing scenes.",
                  )}
                </p>
              </details>
              {items.length > 0 && (
                <Evidence key={items.length} id={id} items={items} />
              )}
            </>
          )}
          {album.warning && (
            <p role="alert">
              {tr(
                "그림을 읽지 못한 버전이 있습니다. 내보낸 이미지를 직접 추가할 수 있습니다.",
                "Some images could not be read. You can add an exported image manually.",
              )}
            </p>
          )}
          <div className={styles.head}>
            {!editing && (
              <button onClick={() => attachment.current?.click()}>
                {tr("이미지 추가", "Add image")}
              </button>
            )}
            <input
              ref={attachment}
              hidden
              aria-label={tr("직접 첨부 · PNG 또는 JPEG", "Attach PNG or JPEG")}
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
                      ? tr("장면 선택으로", "Back to selection")
                      : tr("장면 목록으로", "Back to scenes")
                    : draft.length
                      ? tr("초안 이어가기", "Continue draft")
                      : tr("작품 이야기 만들기", "Create a story")}
                </button>
                <small>
                  {editing
                    ? draft.length +
                      tr("장 선택 · 최대 12장", " selected · up to 12")
                    : tr(
                        "두 장을 선택하면 나란히 볼 수 있어요.",
                        "Select two scenes to compare them side by side.",
                      )}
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
                {tr("선택한 장면 편집", "Edit selected scenes")}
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
                    <summary>{tr("관리", "Manage")}</summary>
                    <button
                      aria-pressed={s.favorite}
                      onClick={() => run(() => local("favorite", s.id))}
                    >
                      {s.favorite ? "★" : "☆"} {tr("별표", "Favorite")}
                    </button>
                    <button
                      onClick={() => {
                        if (
                          window.confirm(
                            wording(
                              "album.delete",
                              "기기에서 이 장면을 삭제할까요? 이 작업은 되돌릴 수 없습니다.",
                              "Permanently delete this scene from this device?",
                            ),
                          )
                        )
                          void run(() => local("delete", s.id));
                      }}
                    >
                      {tr("삭제", "Delete")}
                    </button>
                  </details>
                )}
              </article>
            ))}
          </div>
          {!(editing && arrange) && limit < items.length && (
            <button onClick={() => more(limit + 12)}>
              {tr("이전 장면 더 보기", "Show earlier scenes")}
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
                {tr("작품 이야기 ·", "Story ·")} {draft.length}
                {tr("장", "")}
              </h2>
              <div className={styles.head}>
                {draft.map((d, i) => (
                  <button
                    key={d.id}
                    aria-pressed={d.id === selected}
                    onClick={() => select(d.id)}
                  >
                    {i + 1} {tr("· 장면", "· Scene")} {d.id}
                    {failed.includes(d.id) ? " !" : ""}
                  </button>
                ))}
              </div>
              {draft
                .filter((d) => failed.includes(d.id))
                .map((d) => (
                  <div role="alert" key={d.id}>
                    {tr("장면", "Scene")} {d.id}
                    {tr("을 불러오지 못했어요.", " could not be loaded.")}
                    <button
                      onClick={() => {
                        select(d.id);
                        retryImage((n) => n + 1);
                      }}
                    >
                      {tr("다시 시도", "Retry")}
                    </button>
                    <button onClick={() => remove(d.id)}>
                      {tr("초안에서 빼기", "Remove from draft")}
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
                            tr("장면 ", "Scene ") +
                            (i + 1) +
                            tr(" 설명", " description")
                          }
                          maxLength={500}
                          placeholder={tr(
                            "어떤 고민을 했나요? (선택)",
                            "What were you considering? (optional)",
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
                          {tr("기록일 포함", "Include record date")}
                        </label>
                        <button
                          aria-pressed={
                            cover ? cover === d.id : i === draft.length - 1
                          }
                          onClick={() => choose(d.id)}
                        >
                          {tr("표지", "Cover")}
                        </button>
                        <button disabled={!i} onClick={() => move(i, -1)}>
                          {tr("앞으로", "Move earlier")}
                        </button>
                        <button
                          disabled={i === draft.length - 1}
                          onClick={() => move(i, 1)}
                        >
                          {tr("뒤로", "Move later")}
                        </button>
                        <button onClick={() => remove(d.id)}>
                          {tr("초안에서 빼기", "Remove from draft")}
                        </button>
                      </div>
                    </div>
                  ),
              )}
              <p>
                {tr(
                  "초안은 앱을 종료하거나 프로젝트를 변경하면 사라져요.",
                  "This draft is lost if you quit the app or switch projects.",
                )}
              </p>
            </>
          )}
        </fieldset>
      )}
      {message && <p role="status">{message}</p>}
    </section>
  );
}
