# 로컬 기록 형식과 호환성

- [지원 형식](formats.json), [기록 규격](record.schema.json), [검증 도구](../packages/sdk/src/index.ts)는 파일을 로컬에서 판독합니다. 스키마의 `$id`는 식별자입니다.
- 이전에 내보낸 자료를 검사할 수 있도록 게시·장면·앱·작업 세션의 데이터 규격과 합성 표본을 보존합니다. 이 저장소에는 게시 클라이언트와 모의 서버가 없습니다.
- [기존 규격 지문](compat-sha256.json)의 15개 파일은 원문 바이트를 유지합니다. [초기 SDK 원문](archive/contracts-v1.0.0-index.ts.txt)은 과거 형식 대조용이며 빌드하지 않습니다. [민감한 키 목록](private-keys.json)은 거절 시험에 쓰는 필드 이름입니다.
- `node contracts/generate.mjs --check`로 생성 결과를, `node --test scripts/qa/*.test.mjs`로 고정 지문과 앱의 오프라인 경계를 검사합니다.

`work-session/1`은 저장 기록과 비교 기준을 최대 1,024개까지 허용합니다. 전체 64 KiB 제한은 그대로입니다. 32개까지 허용하던 [이전 스키마](archive/work-session-32.schema.json)와 [검증 도구](archive/workSession-32.ts.txt)는 원본 지문과 함께 보관합니다. 이전 검증 도구는 확장된 범위의 자료를 읽을 수 없습니다.

[프로젝트 작업 기록서](project-report.schema.json)의 `project-report/1`은 로컬 PDF 첨부 전용입니다. 세션·저장·장면 번호는 이 문서 안에서만 유효합니다. [저장 없는 예제](../fixtures/project-report/small.json)는 단일 저장 기록과 독립적으로 검증합니다.
