import { tr } from "./i18n.js";
import type { LocalAlbum } from "./activityRange";
import { sceneError } from "./sceneError";
import { Evidence } from "./Evidence";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { suggest, type Frame, type Draft } from "./story";
import styles from "./album.module.css";

type Album = { items: Frame[]; enabled: boolean; warning: string | null };
const picture = (data: string) => "data:image/png;base64," + data;
const sources: () => Record<string, string> = () => ({
  observed: tr("저장 관측", "Save detected"),
  rescan: tr("다시 확인", "Recheck"),
  attached: tr("직접 첨부", "Attached manually"),
});
const api = <T,>(id: string, op: string, extra: object = {}) =>
  invoke<T>("scene_action", { id, input: { op, ...extra } });
export function ImageView({ id, scene }: { id: string; scene: number }) {
  const [src, set] = useState("");
  useEffect(() => {
    let mounted = true;
    void api<string>(id, "image", { scene })
      .then((data) => {
        if (mounted) set(picture(data));
      })
      .catch(() => {
        if (mounted) set("error");
      });
    return () => {
      mounted = false;
    };
  }, [id, scene]);
  return src && src !== "error" ? (
    <img src={src} alt={tr("장면 ", "Scene ") + scene} />
  ) : (
    <span>
      {src ? tr("읽을 수 없음", "Unreadable") : tr("불러오는 중", "Loading")}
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
export function SceneAlbum({
  id,
  rows,
  onLink,
}: {
  onLink: (album?: LocalAlbum) => void;
  id: string;
  rows: number;
}) {
  const [album, set] = useState<Album>();
  const [loadError, setLoadError] = useState("");
  const [attempt, retry] = useState(0);
  const [open, expand] = useState(false),
    [editing, edit] = useState(false);
  const [draft, update] = useState<Draft[]>([]),
    [cover, choose] = useState(0),
    [pair, compare] = useState<number[]>([]);
  const [limit, more] = useState(12),
    [busy, wait] = useState(false),
    [message, say] = useState("");
  const sequence = useRef(0);
  const items = album?.items ?? [];
  useEffect(() => {
    let alive = true;
    const seq = ++sequence.current;
    void api<Album>(id, "list")
      .then((result) => {
        if (alive && seq === sequence.current && result?.items) {
          set(result);
          setLoadError("");
        }
      })
      .catch((e: unknown) => {
        if (alive && seq === sequence.current) {
          setLoadError(
            sceneError(e) ??
              tr(
                "장면 저장소 초기화에 실패했습니다. 잠시 후 다시 시도하세요.",
                "Could not initialize scene storage. Try again shortly.",
              ),
          );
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
      await task();
    } catch (e) {
      say(
        sceneError(e) ??
          tr(
            "처리하지 못했습니다. 파일 형식과 저장 공간을 확인하세요.",
            "Could not process. Check file type and storage.",
          ),
      );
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
    if (!draft.length) update(suggest(items));
  }
  if (loadError)
    return (
      <section className={styles.album} role="status">
        <small>{loadError}</small>{" "}
        <button onClick={() => retry((n) => n + 1)}>
          {tr("장면 다시 불러오기", "Reload scenes")}
        </button>
      </section>
    );
  if (!album) return null;
  const visible = items.slice(-limit).reverse();
  return (
    <section
      className={styles.album}
      aria-label={tr("나의 창작 장면", "My creative process")}
      data-open={open}
    >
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
      {open && (
        <fieldset disabled={busy}>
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
              "폴더 기록 중 확인한 저장본부터 적용됩니다. KRA 및 일부 무압축 PSD는 시험 지원합니다. 보관을 꺼도 이전 장면은 남습니다.",
              "Applies to saves detected while recording this folder. KRA and some uncompressed PSD files have experimental support. Turning this off keeps existing scenes.",
            )}
          </p>
          {items.length > 0 && (
            <Evidence key={items.length} id={id} items={items} />
          )}
          {album.warning && (
            <p role="alert">
              {tr(
                "그림을 읽지 못한 버전이 있습니다. 내보낸 이미지를 직접 추가할 수 있습니다.",
                "Some versions could not be read. You can attach exported images manually.",
              )}
            </p>
          )}
          <label>
            {tr("직접 첨부 · PNG 또는 JPEG", "Attach PNG or JPEG")}{" "}
            <input
              type="file"
              accept="image/jpeg,image/png"
              onChange={(e) => {
                const file = e.target.files?.[0];
                if (file) void run(() => local("attach", undefined, file));
                e.target.value = "";
              }}
            />
          </label>
          {items.length > 0 && (
            <div className={styles.head}>
              <button
                className={styles.primary}
                onClick={editing ? () => edit(false) : start}
              >
                {editing
                  ? tr("초안 접기", "Collapse draft")
                  : tr("작품 이야기 만들기", "Create a story")}
              </button>
              <small>
                {tr(
                  "두 장을 선택하면 나란히 볼 수 있습니다.",
                  "Select two images to compare them side by side.",
                )}
              </small>
            </div>
          )}
          <div ref={strip} className={styles.strip}>
            {visible.map((s) => (
              <article key={s.id}>
                <button
                  className={styles.image}
                  data-scene={s.id}
                  aria-pressed={pair.includes(s.id)}
                  onClick={() =>
                    compare(
                      pair.includes(s.id)
                        ? pair.filter((i) => i !== s.id)
                        : [...pair.slice(-1), s.id],
                    )
                  }
                >
                  <ImageView id={id} scene={s.id} />
                </button>
                <p>
                  {s.date} · {sources()[s.source]}
                </p>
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
                        tr(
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
                {editing && (
                  <button
                    disabled={
                      draft.length >= 12 && !draft.some((d) => d.id === s.id)
                    }
                    onClick={() =>
                      draft.some((d) => d.id === s.id)
                        ? remove(s.id)
                        : update([
                            ...draft,
                            { id: s.id, note: "", date: false },
                          ])
                    }
                  >
                    {draft.some((d) => d.id === s.id)
                      ? tr("초안에서 제외", "Remove from draft")
                      : tr("초안에 추가", "Add to draft")}
                  </button>
                )}
              </article>
            ))}
          </div>
          {limit < items.length && (
            <button onClick={() => more(limit + 12)}>
              {tr("이전 장면 더 보기", "Show earlier scenes")}
            </button>
          )}
          {pair.length === 2 && (
            <div className={styles.pair}>
              {pair.map((scene) => (
                <ImageView key={scene} id={id} scene={scene} />
              ))}
            </div>
          )}
          {editing && (
            <>
              <h2>
                {tr("작품 이야기 ·", "Story ·")} {draft.length}
                {tr("장", "")}
              </h2>
              <p>
                {tr(
                  "살펴볼 장면을 순서대로 골라 보세요. 선택한 비교 장면이 모두 포함되면 함께 표시됩니다.",
                  "Choose scenes in order. Including both compared scenes shows them together.",
                )}
              </p>
              {draft.map((d, i) => (
                <div className={styles.row} key={d.id}>
                  <ImageView id={id} scene={d.id} />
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
                      {tr("빼기", "Remove")}
                    </button>
                  </div>
                </div>
              ))}
              <p>
                {tr(
                  "초안의 순서와 설명은 이 화면을 닫으면 사라집니다.",
                  "Draft order and descriptions are lost when you close this view.",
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
