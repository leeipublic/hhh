import { useLayoutEffect, useState, useSyncExternalStore } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { appTitle } from "./editionText";
import { language, selectLanguage, subscribe, t } from "./i18n";

import { catalog, isLocale, locales } from "./catalogRuntime";
export function useLanguage() {
  return useSyncExternalStore(subscribe, language, language);
}

const menuListeners = new Set<() => void>();
let menuFailure = false;
const menuSnapshot = () => menuFailure;
function subscribeMenu(listener: () => void) {
  menuListeners.add(listener);
  return () => {
    menuListeners.delete(listener);
  };
}
let pending = Promise.resolve();
function updateMenu() {
  const selected = language();
  // Serialize calls so a late reply can never replace the last choice.
  pending = pending.then(async () => {
    if (selected !== language()) return;
    try {
      await invoke("set_language", { language: selected });
      menuFailure = false;
    } catch {
      menuFailure = true;
    }
    menuListeners.forEach((notify) => notify());
  });
}

export function useAppLanguage(page?: string) {
  const selected = useLanguage();
  useLayoutEffect(() => {
    document.documentElement.lang = selected;
    document.documentElement.dir = catalog[selected].dir;
    if (isTauri()) updateMenu();
  }, [selected]);
  // The default page name follows the language.
  useLayoutEffect(() => {
    document.title = appTitle(page);
  }, [selected, page]);
}

export function Language() {
  const selected = useLanguage();
  const retry = useSyncExternalStore(subscribeMenu, menuSnapshot, menuSnapshot);
  const [failed, setFailed] = useState(false);
  return (
    <>
      <label>
        {t("language.label")}{" "}
        <select
          value={selected}
          onChange={(e) => {
            const value = e.target.value;
            if (isLocale(value)) setFailed(!selectLanguage(value));
          }}
        >
          {locales.map((tag) => (
            <option key={tag} value={tag} lang={tag}>
              {catalog[tag].name}
            </option>
          ))}
        </select>
      </label>
      {retry && (
        <button type="button" onClick={updateMenu}>
          {t("language.retry")}
        </button>
      )}
      {failed && <p role="alert">{t("language.unsaved")}</p>}
    </>
  );
}
