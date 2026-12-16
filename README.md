# hhh Offline

macOS와 Windows에서 작업 폴더의 변화를 기록하고 이전 저장본과 비교하는 데스크톱 앱입니다. 로컬 기록을 JSON으로 내보내고 포함된 명령줄 도구로 확인할 수 있습니다. 서비스 로그인, 게시, 파일 업로드, 온라인 분류 목록 갱신 기능은 들어 있지 않습니다.

## 기록 시작

1. **폴더 추가**에서 작업 폴더를 고릅니다. 제외할 하위 경로를 설정한 뒤 기록을 시작합니다. 앱 기록을 허용할 수 있는 환경에서는 수집 범위를 확인하고 선택합니다.
2. 파일을 저장하고 이전 버전과의 차이를 확인합니다. 기록을 멈춘 사이에 발견한 파일은 재검사로 표시합니다. 과거 작업을 가져와도 저장 당시의 작업 시간을 추정하지 않습니다.
3. 이력에서 **기록 내보내기**를 선택합니다. 내보낸 파일에 들어 있는 시각과 수치를 검토한 뒤 전달하세요. 원본 파일의 백업은 따로 유지하세요.
4. 창을 닫으면 백그라운드에서 실행될 수 있습니다. 완전히 종료하려면 트레이 메뉴에서 **종료**를 선택합니다.

앱은 OS 자격 증명 저장소로 로컬 기록의 암호화 키를 관리합니다. 데이터 폴더는 macOS의 `~/Library/Application Support/hhh-offline`, Windows의 `%LOCALAPPDATA%\hhh-offline`입니다. 다른 배포판의 데이터베이스나 자격 증명을 가져오지 않습니다. 키를 잃으면 기록을 복원하지 못할 수 있습니다. 데이터베이스 파일을 직접 옮기거나 다른 앱의 파일로 대체하지 마세요.

## 빌드와 검사

[Tauri 2 개발 환경](https://v2.tauri.app/start/prerequisites/), Rust 1.100.1, Node 24.24.0, pnpm 10.34.10이 필요합니다. 개발 환경과 의존성 설치 과정은 네트워크를 사용할 수 있습니다. 앱은 내장 화면으로 실행합니다.

```sh
pnpm install --frozen-lockfile
pnpm -r build
cargo build --locked -p hhh-cli -p hhh-desktop --features custom-protocol
cargo run --locked -p hhh-desktop --features custom-protocol
```

기록의 형식과 비교 근거를 확인하려면 아래 명령에서 예시 파일명을 바꾸세요. 결과에 표시되는 항목별 일치·불일치·근거 부족·미지원 상태를 확인하세요. 종료 코드 0에는 근거 부족이나 미지원도 포함됩니다. 기록만으로 창작자, 작업 시간의 진위, AI 사용 여부를 확인할 수 없습니다.

```sh
cargo run --locked -p hhh-cli -- verify record.json
cargo run --locked -p hhh-cli -- verify record.json --before before.docx --after after.docx
```

[검사 워크플로](.github/workflows/offline.yml) · [규격과 호환성](contracts/README.md) · [기여 안내](CONTRIBUTING.md)

## 라이선스

이 저장소의 hhh 소스 코드는 [Apache License 2.0](LICENSE)을 따릅니다. 수정판을 배포할 때는 라이선스 사본을 제공하고, 변경한 파일에 변경 사실을 표시하며, 관련 고지를 보존하세요. 이 라이선스로 hhh의 상표 사용권이나 온라인 서비스 이용 권한이 부여되지는 않습니다. 수정판의 배포 주체를 명확히 표시해 주세요.

[제3자 구성요소와 배포 시 확인 사항](THIRD_PARTY.md)
