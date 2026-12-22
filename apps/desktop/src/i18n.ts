import { LANGUAGE_KEY } from "./edition.js";

import {
  catalog,
  resolveLocale,
  translate,
  type Key,
  type Locale,
} from "./catalogRuntime.js";
export type Language = Locale;
export const preferredLanguage = resolveLocale;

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
export const locale = () => catalog[current].formatLocale;
export const t = (key: Key, values?: Record<string, string | number>) =>
  translate(current, key, values);

// Compatibility for screens that still pass inline Korean and English strings.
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
  if (current !== "en") return formatRecordedDate(value, locale());
  return value.replace(/^(\d{4})-(\d{2})-(\d{2})/, "$2/$3/$1");
}

export function formatRecordedDate(value: string, format: string) {
  return value.replace(/^\d{4}-\d{2}-\d{2}(?!\d)/, (day) => {
    const date = new Date(day + "T00:00:00Z");
    if (!Number.isFinite(date.getTime()) || !date.toISOString().startsWith(day))
      return day;
    return new Intl.DateTimeFormat(format, {
      timeZone: "UTC",
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    }).format(date);
  });
}
