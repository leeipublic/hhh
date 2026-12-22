import {
  catalog,
  isLocale,
  locales,
  type Key,
  type Locale,
} from "./generated/locales.js";
export { catalog, isLocale, locales, type Key, type Locale };

export function matchDevice<T extends string>(
  device: string,
  installed: readonly T[],
): T | "en" {
  let target: Intl.Locale;
  try {
    target = new Intl.Locale(device);
  } catch {
    return "en";
  }
  const exact = installed.find((tag) => tag === target.baseName);
  if (exact) return exact;
  // Do not choose a random regional variant, or equate different languages
  // merely because both use the same script.
  if (!target.language) return "en";
  const full = target.maximize();
  const script = target.language + "-" + full.script;
  return (
    installed.find((tag) => tag === script) ??
    installed.find(
      (tag) =>
        tag === target.language &&
        new Intl.Locale(tag).maximize().script === full.script,
    ) ??
    "en"
  );
}
export function resolveLocale(saved: string | null, device: string): Locale {
  return isLocale(saved) ? saved : matchDevice(device, locales);
}
type Values = Record<string, string | number>;
type Phrase =
  | string
  | ({ other: string } & Partial<Record<Intl.LDMLPluralRule, string>>);
export function formatMessage(
  format: string,
  phrase: Phrase,
  values: Values,
): string {
  let text: string;
  if (typeof phrase === "string") text = phrase;
  else {
    if (typeof values.count !== "number")
      throw new Error("Numeric count required");
    text =
      phrase[new Intl.PluralRules(format).select(values.count)] ?? phrase.other;
  }
  return text.replace(/\{(\w+)\}/g, (slot, name: string) => {
    if (!Object.hasOwn(values, name)) return slot;
    const v = values[name];
    return typeof v === "number" ? new Intl.NumberFormat(format).format(v) : v;
  });
}
export function translate(locale: Locale, key: Key, values?: Values): string {
  const pack = catalog[locale];
  const phrase: Phrase = pack.messages[key] ?? catalog.en.messages[key];
  return !values && typeof phrase === "string"
    ? phrase
    : formatMessage(pack.formatLocale, phrase, values ?? {});
}
