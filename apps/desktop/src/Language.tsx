import { useLayoutEffect, useState, useSyncExternalStore } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { appTitle } from "./editionText";
import { language, selectLanguage, subscribe, tr } from "./i18n";

export function useLanguage() {
  return useSyncExternalStore(subscribe, language, language);
}

export function useAppLanguage(page?: string) {
  const selected = useLanguage();
  useLayoutEffect(() => {
    document.documentElement.lang = selected;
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
        {tr("언어", "Language")}{" "}
        <select
          value={selected}
          onChange={(e) => {
            setFailed(!selectLanguage(e.target.value === "ko" ? "ko" : "en"));
          }}
        >
          <option value="ko" lang="ko">
            한국어
          </option>
          <option value="en" lang="en">
            English
          </option>
        </select>
      </label>
      {failed && (
        <p role="alert">
          {tr(
            "언어 설정을 저장하지 못했어요. 이번 실행에만 적용돼요.",
            "Could not save your choice. It applies until you quit.",
          )}
        </p>
      )}
    </>
  );
}
