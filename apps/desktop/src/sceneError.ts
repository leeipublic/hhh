import { t as localize, tr } from "./i18n.js";
const problem: () => Record<string, string> = () => ({
  root_changed: localize(
    "sceneError.folderMovedOrReplacedReconnectTheOriginal",
  ),
  root_mismatch: localize("sceneError.sceneLinkedToADifferentFolderCheck"),
  outside_scope: localize("sceneError.cannotAccessTheSelectedFolderCheckThe"),
  unknown_project: localize(
    "sceneError.projectConnectionMissingSelectTheWorkFolder",
  ),
  key_missing: localize("sceneError.storageKeyMissingCheckTheWindowsOr"),
  key_unavailable: localize(
    "sceneError.cannotAccessDeviceKeyCheckYourCredential",
  ),
  decrypt: localize("sceneError.cannotDecryptScenesCheckTheOriginalAccount"),
  schema: localize("sceneError.sceneStorageVersionMismatchOpenWithThe"),
  sqlite_version: localize(
    "sceneError.incompatibleDatabaseVersionUseTheLatestApp",
  ),
  storage: localize("sceneError.couldNotOpenSceneStorageCheckFree"),
});
// `more` adds codes and their Korean and English text; codes above win.
export function sceneError(
  error: unknown,
  more: Readonly<Record<string, readonly [string, string]>> = {},
) {
  const code = String(error);
  if (
    /not allowed|forbidden|denied|permissions?|command .*not found/i.test(code)
  )
    return localize("sceneError.thisAppLacksPermissionToUseScenes");
  if (Object.hasOwn(problem(), code)) return problem()[code];
  if (!Object.hasOwn(more, code)) return undefined;
  const [ko, en] = more[code];
  return tr(ko, en);
}
