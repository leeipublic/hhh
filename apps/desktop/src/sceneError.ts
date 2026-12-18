import { tr } from "./i18n.js";
const problem: () => Record<string, string> = () => ({
  root_changed: tr(
    "폴더가 이동했거나 교체됐습니다. 원래 작업 폴더를 다시 연결하세요.",
    "Folder moved or replaced. Reconnect the original work folder.",
  ),
  root_mismatch: tr(
    "장면과 연결된 작업 폴더가 다릅니다. 원래 폴더를 확인하세요.",
    "Scene linked to a different folder. Check the original folder.",
  ),
  outside_scope: tr(
    "선택한 폴더에 접근할 수 없습니다. 연결 경로를 확인하세요.",
    "Cannot access the selected folder. Check the path.",
  ),
  unknown_project: tr(
    "프로젝트 연결을 찾지 못했습니다. 작업 폴더를 다시 선택하세요.",
    "Project connection missing. Select the work folder again.",
  ),
  key_missing: tr(
    "이 기기의 저장 키가 없습니다. 기록을 만든 Windows 또는 macOS 계정을 확인하세요.",
    "Storage key missing. Check the Windows or macOS account used to make these records.",
  ),
  key_unavailable: tr(
    "기기 키에 접근할 수 없습니다. 자격 증명 저장소를 확인하세요.",
    "Cannot access device key. Check your credential store.",
  ),
  decrypt: tr(
    "장면 정보를 복호화할 수 없습니다. 기록을 만든 계정과 기기를 확인하세요.",
    "Cannot decrypt scenes. Check the original account and device.",
  ),
  schema: tr(
    "이 앱과 장면 저장소의 버전이 맞지 않습니다. 최신 앱에서 열어 주세요.",
    "Scene storage version mismatch. Open with the latest app.",
  ),
  sqlite_version: tr(
    "데이터베이스 버전이 호환되지 않습니다. 최신 앱을 사용하세요.",
    "Incompatible database version. Use the latest app.",
  ),
  storage: tr(
    "장면 저장소를 열지 못했습니다. 디스크 여유 공간과 쓰기 권한을 확인하세요.",
    "Could not open scene storage. Check free space and write permissions.",
  ),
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
    return tr(
      "앱에 장면 기능을 실행할 권한이 없습니다. 최신 실행본을 확인하세요.",
      "This app lacks permission to use scenes. Check the latest build.",
    );
  if (Object.hasOwn(problem(), code)) return problem()[code];
  if (!Object.hasOwn(more, code)) return undefined;
  const [ko, en] = more[code];
  return tr(ko, en);
}
