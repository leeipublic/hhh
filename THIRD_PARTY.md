# 제3자 구성요소

소스 저장소에는 빌드에 필요한 패키지의 버전과 무결성 정보가 들어 있습니다. 각 패키지에는 해당 저작권자의 라이선스가 적용됩니다. 아래 표는 배포자가 고지를 준비할 때 확인할 위치를 안내합니다.

| 범위 | 확인할 자료 |
|---|---|
| Rust 앱과 CLI | [Cargo.lock](Cargo.lock), 대상 OS별 Cargo 메타데이터, 각 크레이트의 라이선스와 고지 파일 |
| 데스크톱 화면과 규격 검사 | [pnpm-lock.yaml](pnpm-lock.yaml), 각 패키지의 라이선스와 번들에 남은 고지 |
| 네이티브 라이브러리와 설치 도구 | SQLite 등 포함된 원본, 동적 라이브러리와 설치 파일의 실제 구성 |

## 바이너리를 배포할 때

1. 빌드에 사용한 커밋과 대상 OS를 기록합니다. 아래 예시의 대상 트리플은 실제 빌드 환경에 맞춥니다.

   ```sh
   cargo metadata --locked --format-version 1 --filter-platform aarch64-apple-darwin
   cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc
   pnpm licenses list --json
   ```

2. 빌드·테스트에만 쓰인 항목과 실제 배포물에 포함되는 항목을 대조합니다. 메타데이터에 로컬 경로가 들어 있으므로 원본 출력을 그대로 게시하지 마세요.
3. 배포물에 포함된 버전별로 저작권 문구, 라이선스 원문, 필요한 고지와 소스 제공 방법을 정리하고 설치 파일 및 앱에서 확인할 수 있게 합니다. 이 안내만으로 개별 구성요소의 고지를 대신할 수 없습니다.
