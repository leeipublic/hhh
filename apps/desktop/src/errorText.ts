// Error text for both editions. The official edition copies this file byte
// for byte, so it imports only the shared i18n module and holds no network
// code. Keep each Korean sentence next to its English translation.
import { tr, locale } from "./i18n.js";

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
  folder_unavailable: tr(
    "일부 폴더를 확인하지 못했습니다. 폴더가 이동·삭제됐거나 접근 권한이 없는지 확인한 뒤 다시 시도하세요.",
    "Some folders couldn’t be checked. Check for moved or deleted folders or missing access, then retry.",
  ),
  unopenable: tr(
    "지원 파일을 열 수 없습니다. 하드 링크이거나 아직 내려받지 않은 클라우드 파일일 수 있습니다. 파일을 내려받거나 일반 파일로 복사한 뒤 다시 시도하세요.",
    "Supported files can’t be opened. They may be hard links or cloud files not yet downloaded. Download them or save a regular copy, then retry.",
  ),
  network_folder: tr(
    "네트워크 폴더는 기록할 수 없습니다. 이 기기의 폴더를 선택하세요.",
    "Network folders can’t be recorded. Choose a folder on this device.",
  ),
  index: tr(
    "색인이 중단됐습니다. ‘변경 내역과 제외 폴더’에서 ‘색인 다시 만들기’를 누르세요.",
    "Indexing stopped. Open Changes and excluded folders and use Rebuild index.",
  ),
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
      ? tr(
          "잠긴 파일을 닫고 다시 시도하세요.",
          "Close locked files and try again.",
        )
      : tr(
          "기록을 시작하기 전에 폴더를 다시 확인하세요.",
          "Check the folder before recording.",
        ))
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
  return tr(`외 ${n}개`, `and ${n} more`);
}

/** Per-file problems shown as a title with details. */
export const fileIssues: () => Record<string, [string, string]> = () => ({
  mismatch: [
    tr(
      "일부 파일의 형식이 확장자와 일치하지 않습니다.",
      "Some file formats do not match their extensions.",
    ),
    tr(
      "제작 프로그램에서 파일 형식과 확장자를 확인하세요. 다시 저장하면 자동으로 확인합니다.",
      "Check formats and extensions in the original app. Saving again triggers a new check.",
    ),
  ],
  damaged: [
    tr("일부 파일이 불완전합니다.", "Some files are incomplete."),
    tr(
      "저장이 끝난 뒤 제작 프로그램에서 파일이 열리는지 확인하세요. 다시 저장하면 자동으로 확인합니다.",
      "Once saving is complete, check that the files open in their original app. Saving again triggers a new check.",
    ),
  ],
  limited: [
    tr(
      "일부 파일이 분석 한도를 넘었습니다.",
      "Some files exceed analysis limits.",
    ),
    tr(
      "파일 크기나 압축을 푼 용량을 확인하세요. 더 작은 작업본을 저장하면 다시 분석합니다.",
      "Check file sizes, including uncompressed size. Save a smaller copy to retry.",
    ),
  ],
  unreadable: [
    tr("일부 파일을 읽지 못했습니다.", "Some files could not be read."),
    tr(
      "파일 형식과 접근 권한을 확인하세요. 다시 저장하면 자동으로 확인합니다.",
      "Check file formats and access permissions. Saving again triggers a new check.",
    ),
  ],
});
/** One sentence per error code from the desktop runtime. */
export const messages: () => Record<string, string> = () => ({
  ...indexText(),
  // Internal: a value that could not be stored. Shown like a stopped index.
  encode: indexText().index,
  stale: tr(
    "기록 상태가 바뀌었어요. 현재 상태를 확인해 주세요.",
    "Recording status changed. Check the current status.",
  ),
  journal: tr(
    "세션을 저장하지 못했어요. 저장 권한과 여유 공간을 확인해 주세요.",
    "Could not save session. Check permissions and free space.",
  ),
  watch: tr(
    "폴더의 변경을 확인할 수 없어요. 연결과 접근 권한을 확인하고 다시 시도하세요.",
    "Cannot watch this folder. Check the connection and access, then try again.",
  ),
  busy: tr(
    "가져오기가 끝난 다음 기록을 시작하세요.",
    "Finish importing before you start recording.",
  ),
  incomplete: tr(
    "일부 파일에 접근할 수 없어요. 폴더 권한을 확인하세요.",
    "Some files are inaccessible. Check folder permissions.",
  ),
  ambiguous: tr(
    "연결 가능한 이력이 여러 개여서 중단했습니다. 원래 프로젝트의 이력을 확인하세요.",
    "Stopped because more than one history could be linked. Check the original project.",
  ),
  overlap: tr(
    "선택한 위치에 다른 이력이 있습니다. 이력이 겹치지 않는 위치로 원본 폴더를 옮긴 뒤 다시 선택하세요.",
    "This location contains another history. Move the original folder to a separate location and select it again.",
  ),
  decrypt: tr(
    "이력의 잠금을 해제할 수 없습니다. 이 기기의 원래 사용자 계정을 확인하세요.",
    "Cannot unlock history. Check the original user account on this device.",
  ),
  root_changed: tr(
    "폴더가 다른 폴더로 바뀌어 기록을 중지했습니다. 원래 폴더를 복원하세요.",
    "The folder was replaced. Recording stopped. Restore the original folder.",
  ),
  locked: tr(
    "사용 중인 파일을 확인하지 못했습니다. 해당 파일을 닫고 다시 시도하세요.",
    "A file is locked. Close it and try again.",
  ),
  unavailable: tr(
    "일부 경로를 확인하지 못했습니다. 폴더가 이동했거나 삭제됐는지 확인하고 다시 시도하세요.",
    "Some paths couldn’t be checked. Check for moved or deleted folders and retry.",
  ),
  pause_storage: tr(
    "기록을 중지했지만 설정을 저장하지 못했습니다. 앱을 다시 열면 기록이 시작될 수 있습니다. 저장 권한을 확인하세요.",
    "Recording stopped but the setting could not be saved. Recording may resume when you reopen the app. Check write permissions.",
  ),
  restore_failed: tr(
    "일부 프로젝트를 불러오지 못했습니다. 폴더와 자격 증명 접근 권한을 확인하세요.",
    "Could not restore some projects. Check folder and credential access.",
  ),
  autostart: tr(
    "로그인할 때 실행 설정을 저장하지 못했습니다. 시스템 권한을 확인하세요.",
    "Could not save launch preference. Check system permissions.",
  ),
  consent_changed: tr(
    "앱 기록 설정이 바뀌었습니다. 다시 시작해 주세요.",
    "App recording settings changed. Start again to confirm.",
  ),
  recording_overlap: tr(
    "겹치는 폴더의 기록이나 가져오기가 진행 중입니다. 해당 작업을 마친 후 다시 시도하세요.",
    "Another overlapping folder is recording or importing. Finish that task and try again.",
  ),
  nested_root: tr(
    "이미 선택한 폴더와 겹칩니다. 다른 폴더를 선택하세요.",
    "Overlaps a selected folder. Choose another.",
  ),
  scope: tr(
    "폴더에 접근할 수 없습니다. 권한을 확인하세요.",
    "Cannot access folder. Check permissions.",
  ),
  outside_scope: tr(
    "로컬 폴더를 다시 선택하세요.",
    "Select the local folder again.",
  ),
  already_tracking: tr(
    "다른 창에서 기록 중입니다. 먼저 중지하세요.",
    "Recording in another window. Stop there first.",
  ),
  key_missing: tr(
    "저장 키가 없습니다. 이 기기의 원래 사용자로 로그인하세요.",
    "Storage key missing. Sign in as the original device user.",
  ),
  key_once: tr(
    "한 번만 허용한 항목은 다시 잠깁니다. 다음 요청에서 앱과 항목을 확인하고 ‘항상 허용’을 선택해 주세요.",
    "One-time access expired. Verify the app and item before choosing Always Allow on the next request.",
  ),
  key_unavailable: tr(
    "자격 증명 저장소를 잠금 해제하세요.",
    "Unlock your credential store.",
  ),
  storage: tr(
    "저장 위치의 권한과 여유 공간을 확인하세요.",
    "Check write permissions and free space.",
  ),
  full: tr(
    "저장 공간을 확보한 뒤 다시 시작하세요.",
    "Free up storage and restart.",
  ),
  export_extension: tr(
    "파일 확장자를 .json으로 지정하세요.",
    "Use the .json file extension.",
  ),
  export_exists: tr("새 파일 이름을 선택하세요.", "Choose a new file name."),
  unreadable: tr(
    "일부 파일을 읽지 못했습니다. 파일 형식과 접근 권한을 확인하세요.",
    "Some files could not be read. Check formats and permissions.",
  ),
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
    return tr(
      "상위 프로젝트의 기록·가져오기·색인이 끝나고 오류가 없는지 확인한 뒤 폴더를 다시 선택하세요.",
      "Make sure the parent project has finished recording, importing, and indexing and shows no error, then select the folder again.",
    );
  const cause = own(splitCause, code);
  const text = cause === undefined ? undefined : own(messages(), cause);
  if (cause === undefined || text === undefined)
    return tr(
      "분리 상태를 확인하고 폴더를 다시 선택해 주세요.",
      "Check the projects and select the folder again.",
    );
  return selectsFolder.includes(cause)
    ? text
    : `${text} ${tr("다시 시도하려면 폴더를 다시 선택하세요.", "To try again, select the folder again.")}`;
}
export const message = (key: unknown) =>
  own(messages(), key) ??
  tr(
    "작업을 완료하지 못했습니다. 폴더 권한을 확인하고 다시 시도하세요.",
    "Could not complete the operation. Check folder access and try again.",
  );

/** Why a window could not be chosen, started or stopped. Every sentence
 * also holds while file recording goes on. */
const mediaText = () => ({
  cancelled: tr(
    "창 선택을 취소했어요. 기존 녹화와 파일 기록은 그대로예요.",
    "Window selection cancelled. Other recordings and file recording continue.",
  ),
  unsupported: tr(
    "이 빌드에서는 창 녹화를 지원하지 않아요. 파일 기록은 계속돼요.",
    "This build doesn’t support window recording. File recording continues.",
  ),
  not_connected: tr(
    "창 녹화가 아직 준비되지 않았어요. 파일 기록은 계속돼요.",
    "Window recording isn’t ready yet. File recording continues.",
  ),
  permission: tr(
    "화면 기록 권한이 없어요. 시스템 설정에서 권한을 허용한 뒤 창을 다시 선택하세요.",
    "Screen recording permission is missing. Allow it in System Settings, then choose the window again.",
  ),
  excluded: tr(
    "녹화에서 제외한 앱의 창이에요. 다른 창을 선택하세요.",
    "This app is excluded from recording. Choose another window.",
  ),
  expired: tr(
    "선택한 지 오래되어 창 선택이 만료됐어요. 창을 다시 선택하세요.",
    "The window selection expired. Choose the window again.",
  ),
  limit: tr(
    "동시에 녹화할 수 있는 창 수를 넘었어요. 다른 창을 먼저 중지하세요.",
    "Too many windows are recording. Stop one first.",
  ),
  session: tr(
    "작업 세션이 바뀌었어요. 기록 상태를 확인하고 창을 다시 선택하세요.",
    "The work session changed. Check recording status and choose the window again.",
  ),
  stale: tr(
    "녹화 상태가 바뀌었어요. 현재 상태를 확인해 주세요.",
    "Recording status changed. Check the current status.",
  ),
  space: tr(
    "녹화 저장 공간이 부족해요. 지난 녹화를 정리하거나 한도를 늘리세요. 파일 기록은 계속돼요.",
    "Recording storage is full. Delete earlier recordings or raise the limit. File recording continues.",
  ),
  no_scenes: tr(
    "사용할 장면이 없어요. 녹화된 구간이 너무 짧거나 모두 제외됐어요.",
    "No scenes to use. The recording is too short or fully excluded.",
  ),
});
/** The sentence for a media error code. */
export const mediaMessage = (code: unknown) =>
  own(mediaText(), code) ??
  tr(
    "창 녹화 작업을 완료하지 못했어요. 파일 기록은 계속돼요.",
    "Couldn’t complete the window recording task. File recording continues.",
  );

/** Why a window has no footage for a while. */
export const gapText = (reason: unknown) =>
  own(
    {
      paused: tr("일시정지", "Paused"),
      signal: tr("창이 최소화됐거나 신호가 끊김", "Minimized or no signal"),
      permission: tr("권한 철회", "Permission withdrawn"),
      target: tr(
        "창이 닫혔거나 창 전체를 녹화할 수 없음",
        "Window closed or not fully available",
      ),
      space: tr("저장 공간 부족", "Out of storage"),
      encoder: tr("인코더 오류", "Encoder error"),
      damaged: tr("손상되어 복구하지 못함", "Damaged, not recovered"),
      clock: tr("시간 오차가 커서 제외", "Clock drift, left out"),
    },
    reason,
  ) ?? tr("녹화 공백", "Recording gap");
