import { useLayoutEffect, useState, useSyncExternalStore } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { language, selectLanguage, subscribe, tr } from "./i18n";

export function useLanguage() {
  return useSyncExternalStore(subscribe, language);
}

export function useAppLanguage() {
  const selected = useLanguage();
  useLayoutEffect(() => {
    document.documentElement.lang = selected;
    document.title = "hhh Offline · " + tr("작업 기록", "Work log");
    if (isTauri()) {
      void invoke("set_language", { language: selected }).catch(() => {
        console.warn("Could not update native menu language.");
      });
    }
  }, [selected]);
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
