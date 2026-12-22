import config from "../src-tauri/tauri.conf.json" with { type: "json" };
import { APP_NAME, EDITION_LABEL } from "./edition.js";
import { tr } from "./i18n.js";

// Visible text that names the edition. Shared code builds it from the
// edition's identifiers only.

/** Window title: the product name, then the page, the work log by default. */
export function appTitle(page?: string) {
  return APP_NAME + " · " + (page ?? tr("작업 기록", "Work log"));
}

/** The edition and version shown in About. */
export function aboutLabel() {
  return tr(EDITION_LABEL.ko, EDITION_LABEL.en) + " · v" + config.version;
}
