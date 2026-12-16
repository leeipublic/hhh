const problem: Record<string, string> = {
  root_changed:
    "폴더가 이동했거나 교체됐습니다. 원래 작업 폴더를 다시 연결하세요.",
  root_mismatch: "장면과 연결된 작업 폴더가 다릅니다. 원래 폴더를 확인하세요.",
  outside_scope: "선택한 폴더에 접근할 수 없습니다. 연결 경로를 확인하세요.",
  unknown_project:
    "프로젝트 연결을 찾지 못했습니다. 작업 폴더를 다시 선택하세요.",
  key_missing:
    "이 기기의 저장 키가 없습니다. 기록을 만든 Windows 또는 macOS 계정을 확인하세요.",
  key_unavailable:
    "기기 키에 접근할 수 없습니다. 자격 증명 저장소를 확인하세요.",
  decrypt:
    "장면 정보를 복호화할 수 없습니다. 기록을 만든 계정과 기기를 확인하세요.",
  schema:
    "이 앱과 장면 저장소의 버전이 맞지 않습니다. 최신 앱에서 열어 주세요.",
  sqlite_version:
    "데이터베이스 버전이 호환되지 않습니다. 최신 앱을 사용하세요.",
  storage:
    "장면 저장소를 열지 못했습니다. 디스크 여유 공간과 쓰기 권한을 확인하세요.",
};
export function sceneError(error: unknown) {
  const code = String(error);
  if (
    /not allowed|forbidden|denied|permissions?|command .*not found/i.test(code)
  )
    return "앱에 장면 기능을 실행할 권한이 없습니다. 최신 실행본을 확인하세요.";
  return Object.hasOwn(problem, code) ? problem[code] : undefined;
}
