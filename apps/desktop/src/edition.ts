// Identifiers of this edition. They tell installations apart and keep the
// saved language of existing installations readable. Shared code takes the
// product name and the edition label from here, never from a literal.

/** Product name, the first part of every window title. */
export const APP_NAME = "hhh Offline";
/** Local storage key of the chosen display language. */
export const LANGUAGE_KEY = "hhh-offline.language";
/** Edition shown in About, in each display language. */
export const EDITION_LABEL = { ko: "오프라인", en: "Offline" } as const;
