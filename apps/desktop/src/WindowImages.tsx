import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { Icon } from "./Icons";
import { t, locale } from "./i18n.js";
import { useSnapshot } from "./slots";
import styles from "./album.module.css";

type Still = { id: string; at: number; bytes: number };

// Only metadata reaches the webview. Opening a picture uses a native viewer.
export function WindowImages({
  project,
  session,
  showEmpty = false,
}: {
  project: string;
  session?: string;
  showEmpty?: boolean;
}) {
  const [items, setItems] = useState<Still[]>([]);
  const [loaded, markLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [confirm, setConfirm] = useState("");
  const [limit, setLimit] = useState(12);
  const [version, update] = useState(0);
  const progress = useSnapshot()?.media?.[project]?.imageCount;
  useEffect(() => {
    let current = true;
    void invoke<Still[]>("window_images", { project, session }).then(
      (list) => {
        if (current) {
          setItems(list);
          markLoaded(true);
          setFailed(false);
        }
      },
      () => {
        if (current) setFailed(true);
      },
    );
    return () => {
      current = false;
    };
  }, [project, session, version, progress]);
  const act = async (id: string, remove = false) => {
    setBusy(true);
    setFailed(false);
    try {
      await invoke(remove ? "window_image_delete" : "window_image_open", {
        project,
        session,
        id,
      });
      if (remove) {
        setItems((list) => list.filter((item) => item.id !== id));
        setConfirm("");
        update((n) => n + 1);
      }
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  };
  if (!items.length && !failed)
    return showEmpty && loaded ? (
      <small>
        <Icon name="screen" /> {t("windowImages.count", { count: 0 })}
      </small>
    ) : null;
  const date = new Intl.DateTimeFormat(locale(), {
    dateStyle: "medium",
    timeStyle: "medium",
  });
  return (
    <section className={styles.stills}>
      {failed && (
        <p role="alert">
          {t("windowImages.error")}{" "}
          <button onClick={() => update((n) => n + 1)}>
            {t("windowImages.retry")}
          </button>
        </p>
      )}
      {items.length > 0 && (
        <details>
          <summary>
            <Icon name="screen" />{" "}
            {t("windowImages.count", { count: items.length })}
          </summary>
          <p>{t("windowImages.local")}</p>
          {items.slice(0, limit).map(({ id, at }) => (
            <div key={id}>
              <button disabled={busy} onClick={() => void act(id)}>
                {date.format(at)} · {t("windowImages.open")}
              </button>
              {confirm === id ? (
                <>
                  <span>{t("windowImages.confirm")}</span>
                  <button disabled={busy} onClick={() => setConfirm("")}>
                    {t("journal.cancel")}
                  </button>
                  <button
                    disabled={busy}
                    className="danger"
                    onClick={() => void act(id, true)}
                  >
                    {t("sceneAlbum.delete")}
                  </button>
                </>
              ) : (
                <button disabled={busy} onClick={() => setConfirm(id)}>
                  {t("sceneAlbum.delete")}
                </button>
              )}
            </div>
          ))}
          {items.length > limit && (
            <button onClick={() => setLimit((n) => n + 12)}>
              {t("sceneAlbum.showEarlierScenes")}
            </button>
          )}
        </details>
      )}
    </section>
  );
}
