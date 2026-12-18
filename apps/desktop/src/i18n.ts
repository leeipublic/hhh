import { LANGUAGE_KEY } from "./edition.js";

export type Language = "en" | "ko";

export function preferredLanguage(
  saved: string | null,
  system: string,
): Language {
  if (saved === "en" || saved === "ko") return saved;
  return /^ko(?:-|$)/i.test(system) ? "ko" : "en";
}

function initialLanguage(): Language {
  // CLI readers have no app preferences. Keep their original display language.
  if (typeof window === "undefined") return "ko";
  let saved = null;
  try {
    saved = window.localStorage.getItem(LANGUAGE_KEY);
  } catch {
    // Storage may be disabled by the host.
  }
  return preferredLanguage(saved, window.navigator.language);
}

let current = initialLanguage();
export const language = () => current;
export const locale = () => (current === "ko" ? "ko-KR" : "en-US");

// Keep each UI string and its translation together. Only UI literals belong
// here. User data, record fields and paths are interpolated by the caller.
export const tr = (ko: string, en: string) => (current === "ko" ? ko : en);
export function quantity(
  value: number,
  unit: string,
  singular: string,
  plural = singular + "s",
) {
  return (
    value.toLocaleString(locale()) +
    tr(unit, " " + (value === 1 ? singular : plural))
  );
}

const listeners = new Set<() => void>();
export function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
export function selectLanguage(value: Language) {
  current = value;
  listeners.forEach((notify) => notify());
  try {
    window.localStorage.setItem(LANGUAGE_KEY, value);
    return true;
  } catch {
    return false;
  }
}

// Format just the calendar part. The record's original time and offset
// belong to the observation and must not shift into another day.
export function displayDate(value: string | undefined) {
  if (!value || current === "ko") return value;
  return value.replace(/^(\d{4})-(\d{2})-(\d{2})/, "$2/$3/$1");
}
