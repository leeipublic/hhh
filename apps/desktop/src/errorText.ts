// Error text for both editions. The official edition copies this file byte
// for byte, so it imports only the shared i18n module and holds no network
// code. Resolve messages only when they are displayed.
import { t as localize, tr, locale } from "./i18n.js";

const own = <T>(table: Record<string, T>, key: unknown) => {
  const name = String(key);
  return Object.hasOwn(table, name) ? table[name] : undefined;
};

/** Codes for a project whose folder check could not finish. */
export type IndexCode =
  | "folder_unavailable"
  | "unopenable"
  | "network_folder"
  | "index"
  | "encode";

const indexText = () => ({
  folder_unavailable: localize("errorText.someFoldersCouldnTBeCheckedCheck"),
  unopenable: localize("errorText.supportedFilesCanTBeOpenedThey"),
  network_folder: localize("errorText.networkFoldersCanTBeRecordedChoose"),
  index: localize("errorText.indexingStoppedOpenChangesAndExcludedFolders"),
});

/** The guidance for an index code, or undefined for any other code. */
export function indexGuidance(code: unknown): string | undefined {
  // "encode" is internal and reads like a stopped index.
  return own(indexText(), code === "encode" ? "index" : code);
}

/** The short hint on the project card when its folder check failed. */
export function indexFailureHint(code: unknown): string {
  return (
    indexGuidance(code) ??
    (code === "locked"
      ? localize("errorText.closeLockedFilesAndTryAgain")
      : localize("errorText.checkTheFolderBeforeRecording"))
  );
}

/**
 * Supported files that could not be opened while the rest of the project is
 * recorded. A failed project does not claim that recording continues.
 */
export function unreadableNotice(count: number, failed = false): string {
  const n = count.toLocaleString(locale());
  return failed
    ? tr(
        `지원 파일 ${n}개를 열지 못했어요.`,
        `Couldn’t open ${n} supported ${count === 1 ? "file" : "files"}.`,
      )
    : tr(
        `지원 파일 ${n}개를 열지 못했어요. 나머지 파일은 계속 기록돼요.`,
        `Couldn’t open ${n} supported ${count === 1 ? "file" : "files"}. Other files are still recorded.`,
      );
}

/** The paths beyond those listed, if any. */
export function moreUnreadable(count: number, listed: number): string {
  const n = (count - listed).toLocaleString(locale());
  return localize("errorText.andNMore", { n: String(n) });
}

/** Per-file problems shown as a title with details. */
export const fileIssues: () => Record<string, [string, string]> = () => ({
  mismatch: [
    localize("errorText.someFileFormatsDoNotMatchTheir"),
    localize("errorText.checkFormatsAndExtensionsInTheOriginal"),
  ],
  damaged: [
    localize("errorText.someFilesAreIncomplete"),
    localize("errorText.onceSavingIsCompleteCheckThatThe"),
  ],
  limited: [
    localize("errorText.someFilesExceedAnalysisLimits"),
    localize("errorText.checkFileSizesIncludingUncompressedSizeSave"),
  ],
  unreadable: [
    localize("errorText.someFilesCouldNotBeRead"),
    localize("errorText.checkFileFormatsAndAccessPermissionsSaving"),
  ],
});
/** One sentence per error code from the desktop runtime. */
export const messages: () => Record<string, string> = () => ({
  ...indexText(),
  // Internal: a value that could not be stored. Shown like a stopped index.
  encode: indexText().index,
  stale: localize("errorText.recordingStatusChangedCheckTheCurrentStatus"),
  journal: localize("errorText.couldNotSaveSessionCheckPermissionsAnd"),
  watch: localize("errorText.cannotWatchThisFolderCheckTheConnection"),
  busy: localize("errorText.finishImportingBeforeYouStartRecording"),
  incomplete: localize(
    "errorText.someFilesAreInaccessibleCheckFolderPermissions",
  ),
  ambiguous: localize("errorText.stoppedBecauseMoreThanOneHistoryCould"),
  overlap: localize("errorText.thisLocationContainsAnotherHistoryMoveThe"),
  decrypt: localize("errorText.cannotUnlockHistoryCheckTheOriginalUser"),
  root_changed: localize(
    "errorText.theFolderWasReplacedRecordingStoppedRestore",
  ),
  locked: localize("errorText.aFileIsLockedCloseItAnd"),
  unavailable: localize("errorText.somePathsCouldnTBeCheckedCheck"),
  pause_storage: localize("errorText.recordingStoppedButTheSettingCouldNot"),
  restore_failed: localize("errorText.couldNotRestoreSomeProjectsCheckFolder"),
  autostart: localize("errorText.couldNotSaveLaunchPreferenceCheckSystem"),
  consent_changed: localize(
    "errorText.appRecordingSettingsChangedStartAgainTo",
  ),
  recording_overlap: localize(
    "errorText.anotherOverlappingFolderIsRecordingOrImporting",
  ),
  nested_root: localize("errorText.overlapsASelectedFolderChooseAnother"),
  scope: localize("errorText.cannotAccessFolderCheckPermissions"),
  outside_scope: localize("errorText.selectTheLocalFolderAgain"),
  already_tracking: localize(
    "errorText.recordingInAnotherWindowStopThereFirst",
  ),
  key_missing: localize("errorText.storageKeyMissingSignInAsThe"),
  key_once: localize("errorText.oneTimeAccessExpiredVerifyTheApp"),
  key_unavailable: localize("errorText.unlockYourCredentialStore"),
  storage: localize("errorText.checkWritePermissionsAndFreeSpace"),
  full: localize("errorText.freeUpStorageAndRestart"),
  export_extension: localize("errorText.useTheJsonFileExtension"),
  export_exists: localize("errorText.chooseANewFileName"),
  unreadable: localize("errorText.someFilesCouldNotBeReadCheck"),
});
/** Split codes and the sentence above that also fits a failed split. */
const splitCause: Record<string, string> = {
  storage: "storage",
  full: "storage",
  key_unavailable: "key_unavailable",
  key_missing: "key_missing",
  decrypt: "decrypt",
  unopenable: "unopenable",
  folder_unavailable: "folder_unavailable",
  unavailable: "unavailable",
  locked: "locked",
  scope: "scope",
  watch: "watch",
  incomplete: "incomplete",
  read: "unreadable",
  unstable: "unreadable",
  // These already say which folder to select.
  nested_root: "nested_root",
  network_folder: "network_folder",
  outside_scope: "outside_scope",
};
const selectsFolder = ["nested_root", "network_folder", "outside_scope"];

/** Why a folder inside a project could not be registered separately. The
 * dialog can only select a folder again, so each sentence ends with that. */
export function splitFailure(code: unknown): string {
  if (code === "busy")
    return localize("errorText.makeSureTheParentProjectHasFinished");
  const cause = own(splitCause, code);
  const text = cause === undefined ? undefined : own(messages(), cause);
  if (cause === undefined || text === undefined)
    return localize("errorText.checkTheProjectsAndSelectTheFolder");
  return selectsFolder.includes(cause)
    ? text
    : `${text} ${localize("errorText.toTryAgainSelectTheFolderAgain")}`;
}
export const message = (key: unknown) =>
  own(messages(), key) ??
  localize("errorText.couldNotCompleteTheOperationCheckFolder");

/** Why a window could not be chosen, started or stopped. Every sentence
 * also holds while file recording goes on. */
const mediaText = () => ({
  cancelled: localize(
    "errorText.windowSelectionCancelledOtherRecordingsAndFile",
  ),
  unsupported: localize("errorText.thisBuildDoesnTSupportWindowRecording"),
  not_connected: localize("errorText.windowRecordingIsnTReadyYetFile"),
  permission: localize("errorText.screenRecordingPermissionIsMissingAllowIt"),
  excluded: localize("errorText.thisAppIsExcludedFromRecordingChoose"),
  expired: localize("errorText.theWindowSelectionExpiredChooseTheWindow"),
  limit: localize("errorText.tooManyWindowsAreRecordingStopOne"),
  session: localize("errorText.theWorkSessionChangedCheckRecordingStatus"),
  stale: localize("errorText.recordingStatusChangedCheckTheCurrentStatus2"),
  space: localize("errorText.recordingStorageIsFullDeleteEarlierRecordings"),
  no_scenes: localize("errorText.noScenesToUseTheRecordingIs"),
});
/** The sentence for a media error code. */
export const mediaMessage = (code: unknown) =>
  own(mediaText(), code) ??
  localize("errorText.couldnTCompleteTheWindowRecordingTask");

/** Why a window has no footage for a while. */
export const gapText = (reason: unknown) =>
  own(
    {
      paused: localize("errorText.paused"),
      signal: localize("errorText.minimizedOrNoSignal"),
      permission: localize("errorText.permissionWithdrawn"),
      target: localize("errorText.windowClosedOrUnknown"),
      space: localize("errorText.outOfStorage"),
      encoder: localize("errorText.encoderError"),
      damaged: localize("errorText.damagedNotRecovered"),
      clock: localize("errorText.clockDriftLeftOut"),
    },
    reason,
  ) ?? localize("errorText.recordingGap");
