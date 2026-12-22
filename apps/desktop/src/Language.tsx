import { useLayoutEffect, useState, useSyncExternalStore } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { appTitle } from "./editionText";
import { language, selectLanguage, subscribe, t } from "./i18n";

import { catalog, isLocale, locales } from "./catalogRuntime";
export function useLanguage() {
  return useSyncExternalStore(subscribe, language, language);
}

export function useAppLanguage(page?: string) {
  const selected = useLanguage();
  useLayoutEffect(() => {
    document.documentElement.lang = selected;
    document.documentElement.dir = catalog[selected].dir;
    if (isTauri()) {
      void invoke("set_language", { language: selected }).catch(() => {
        console.warn("Could not update native menu language.");
      });
    }
  }, [selected]);
  // The default page name follows the language.
  useLayoutEffect(() => {
    document.title = appTitle(page);
  }, [selected, page]);
}

export function Language() {
  const selected = useLanguage();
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
      {failed && <p role="alert">{t("language.unsaved")}</p>}
    </>
  );
}
