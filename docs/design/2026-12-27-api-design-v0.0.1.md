# Meteg API 설계 v0.0.1

2026-12-27 · 설계 초안 · Rust Axum / TypeScript / Tauri 2 / 브라우저\
[전체 아키텍처](../../ARCHITECTURE.md) · [DB 스키마 v0.0.1](2026-12-27-database-schema-design-v0.0.1.md) · [공용 UI](../../UI.md) · [구현 계획](../../IMPLEMENTATION.md)

**브라우저에서 만든 실행을 데스크톱에서 조회·취소·승인해도 작업은 한 번만 진행된다.** 한 컴퓨터의 `metegd`가 모든 상태와 외부 실행을 소유한다. 두 클라이언트는 같은 `/api/v1`을 호출하고 각자 하나의 SSE 연결을 연다. v0.0.1은 구현 전 계약이며 [부록의 OpenAPI 3.1 명세](#9-openapi-31-명세)와 함께 읽는다.

[경로 목록](#1-경로-목록) · [인증](#2-접속과-인증) · [공통 규칙](#3-공통-규칙) · [실행과 명령](#4-실행-생성과-명령) · [판정](#5-후보-검토와-최종-수락) · [동기화](#6-스냅샷과-sse) · [호출과 비용](#7-호출-이력과-비용) · [검증](#8-구현과-검증)

## 1. 경로 목록

아래 모든 경로 앞에 `/api/v1`을 붙인다. 경로의 ID는 서버가 발급한 리소스 식별자다. 요청·응답 열에 있는 이름은 부록의 `components.schemas`와 일치한다.

| 메서드와 경로 | 권한 | 요청 또는 필터 | 성공 응답 |
|---|---|---|---|
| `POST /auth/exchange` | 일회용 코드 | `Exchange` | `200 ClientSession` |
| `POST /auth/logout` | 로그인 | 본문 없음 | `204` |
| `GET /projects` | read | 페이지 | `200 ProjectPage` |
| `GET /projects/{project_id}` | read | 기준 ref·SHA와 사용 가능한 정책 | `200 ProjectDetail` |
| `GET /snapshot` | read | 대시보드 최초 조회·복구 | `200 Snapshot` |
| `GET /events` | read | `after`, `Last-Event-ID` | `200 text/event-stream` |
| `GET /runs` | read | `project_id`, `state`, 페이지 | `200 RunPage` |
| `POST /runs` | run | `CreateRun` | `202 Receipt` + `Location` |
| `GET /runs/{run_id}` | read | 실행·작업 그래프·입력 요청 | `200 RunDetail` |
| `POST /runs/{run_id}/commands` | run 또는 review | `Command` | `200` 또는 `202 Receipt` |
| `GET /runs/{run_id}/calls` | read | `state`, 페이지 | `200 CallPage` |
| `GET /tasks/{task_id}/attempts` | read | 페이지 | `200 AttemptPage` |
| `GET /attempts/{attempt_id}` | read | 대화·작업 공간·도구·제출 참조 | `200 AttemptDetail` |
| `GET /attempts/{attempt_id}/log` | read | `after`, `limit` | `200 LogPage` |
| `GET /candidates/{candidate_id}` | read | 입력·검사·승인 회차와 차단 사유 | `200 Candidate` |
| `GET /candidates/{candidate_id}/diff` | read | 코드 후보 전용 | `200 Diff` |
| `GET /artifacts/{artifact_id}` | read | 허용된 증거·보고서 미리보기 | `200 Artifact` |

**범위** — 프로젝트 등록, 경로 선택, 정책 작성, 공급자 자격 증명 설정은 신뢰된 로컬 설정을 사용한다. 이 API에는 임의 경로 조회, 셸 명령, 모델 직접 전송, 검사 결과 위조가 가능한 쓰기 경로를 두지 않는다. PTY 입력용 WebSocket과 원격 접속은 후속 버전에서 다룬다.

## 2. 접속과 인증

`metegd`가 `127.0.0.1`에 바인딩하고 같은 출처에서 웹 빌드와 API를 제공한다. Tauri와 브라우저는 동일한 사용자 `principal_id`에 속하되 **각각 다른 인증 세션**을 발급받는다. 에이전트 대화의 `sessions.session_id`는 인증과 무관하다.

1. 로컬 실행기 또는 Tauri 셸이 사용자 전용 IPC로 60초 유효한 일회용 코드를 받는다. 브라우저 진입에 URL 조각을 쓰면 화면이 즉시 조각을 제거한 뒤 교환한다. 쿼리 문자열, 접근 로그, 분석 도구에 코드를 넣지 않는다.
2. `POST /auth/exchange`에 `{"code":"one-time-example"}`을 보낸다. 데몬은 Host와 포트, 정확한 Origin, 코드의 소유자·만료·사용 여부를 확인하고 한 번만 소비한다. `session_token, csrf_token, expires_ms, permissions`를 돌려준다. 예시 코드는 실제 인증값이 아니다.
3. 교환 이후 모든 요청은 `X-Meteg-Session`을 보낸다. POST에는 추가로 `X-CSRF-Token`과 브라우저가 설정한 동일 출처 Origin이 필요하다. 교환은 세션 헤더가 없는 유일한 예외다. 인증 정보는 메모리에만 보관한다. 응답은 `Cache-Control: no-store`로 반환한다.
4. `read`는 허용 프로젝트 조회, `run`은 실행·취소·재배정·입력, `review`는 본인에게 배정된 사람 승인·반려 권한이다. 실행과 검토는 조회 권한도 필요하다. 리소스 ID에서 소속 실행과 프로젝트를 역조회해 매 요청과 이벤트 전달 때 권한을 확인한다.
5. 로그아웃은 해당 인증 세션과 SSE만 종료한다. 다른 창과 실행은 유지한다. 새로고침으로 메모리 토큰이 사라지거나 데몬이 재시작되면 로컬 실행기에서 새 코드를 발급받아 인증한 뒤 스냅샷부터 다시 읽는다. 일시적인 연결 단절은 유효한 세션으로 재접속한다.

**구현 선택** — v0.0.1은 헤더 기반 인증을 사용한다. [EventSource 생성자](https://developer.mozilla.org/en-US/docs/Web/API/EventSource/EventSource)의 옵션에는 임의 인증 헤더 설정이 없어 공용 TypeScript 클라이언트가 [fetch 응답 스트림](https://developer.mozilla.org/en-US/docs/Web/API/Fetch_API/Using_Fetch#streaming_the_response_body)으로 SSE를 읽는다. 교차 출처 CORS 허용을 끄고 자격 증명과 입력 본문을 로그에서 제외한다. [OWASP CSRF 지침](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html)과 [Tauri 권한 모델](https://v2.tauri.app/security/capabilities/)을 적용한다.

## 3. 공통 규칙

### 값과 조회 방식

| 항목 | 계약 |
|---|---|
| 버전 | API 경로는 `v1`, 이 설계의 리비전은 `0.0.1`이다. 비호환 변경은 새 경로 버전에서 제공한다. |
| 형식 | 요청은 UTF-8 JSON, 성공은 `application/json`, 오류는 `application/problem+json`이다. SSE와 본문 없는 204는 예외다. 필수 필드 누락, 정의되지 않은 요청 필드, 중복 JSON 키를 거부한다. |
| 식별자 | 불투명 문자열이다. 예시의 `run-42` 등을 해석하거나 경로로 사용하지 않는다. Git SHA는 전체 40자리 또는 64자리 소문자 16진수다. 콘텐츠 해시는 `sha256:` 뒤에 소문자 16진수 64자다. |
| 큰 정수 | DB의 64비트 값은 모두 부호·선행 0 없는 십진 문자열로 전송한다. `"0"`부터 `"9223372036854775807"`까지 허용한다. 아키텍처 초안의 숫자 `7`은 실제 JSON에서 `"7"`로 확정한다. TypeScript는 비교할 때 `BigInt`를 사용한다. |
| 시각·금액 | `*_ms`는 UTC Unix 밀리초, `*_ns`는 같은 `epoch_id` 안에서만 비교 가능한 단조 시각이다. 1 USD는 `"1000000"` µUSD다. 미관측값은 `null`이다. 슬롯·HTTP 상태·페이지 크기 등 범위가 작은 값은 JSON 숫자다. |
| 목록 페이지 | `limit` 기본 50, 범위 1~100. 첫 요청은 `cursor`를 생략한다. 다음 페이지는 같은 필터와 `next_cursor`를 쓰며 마지막은 `null`이다. 다른 필터·사용자·경로의 커서는 거절한다. |
| 정렬 | 프로젝트는 ID 오름차순, 실행은 `(created_ms, run_id)` 내림차순, 모델 호출은 `(queued_ms, call_id)` 내림차순, 시도는 `generation` 내림차순이다. 서버는 마지막 정렬 키와 필터를 커서에 결합한다. 가변 목록의 현재 상태는 SSE로 갱신한다. |

### 응답 유실과 버전 충돌

**`command_id`는 같은 동작의 재전송을 식별하고 `expected_revision`은 내가 보았던 실행이 여전히 같은지 검사한다.** 사용자 동작마다 새 명령 ID를 생성하고 네트워크 오류로 재전송할 때만 같은 ID와 동일 본문을 사용한다. HTTP 시도마다 발급하는 추적용 `X-Request-ID`와 구분한다.

1. 인증·권한·본문 형식을 확인하고 `(principal_id, command_id)`를 조회한다. 요청 해시는 메서드, 확정된 경로와 대상, 명령 종류, 예상 버전, 정규화된 입력 전체를 포함한다. 토큰과 추적용 헤더는 제외한다.
2. 이미 저장된 동일 요청은 현재 버전·Git 상태·접수 여유를 검사하기 전에 최초 상태 코드와 본문을 반환한다. 생성 응답의 `Location`은 저장된 실행 ID로 복원한다. 같은 ID의 다른 요청은 `409 command_conflict`다.
3. 새 명령은 필요한 Git·파일 검사를 DB 쓰기 잠금 밖에서 수행한다. `BEGIN IMMEDIATE` 안에서 중복 키, 버전, 대상 소유권과 상태를 다시 확인한다. 변경된 실행 버전, `commands` 응답, `events`, 필요한 `outbox`를 한 번에 커밋하고 나서 응답한다.
4. 버전은 하나의 사용자 명령으로 상태가 바뀔 때 한 번 올린다. 작업자 교체, 승인 회차 갱신 등 판단 근거가 바뀌어도 증가한다. 토큰·로그 조각마다 증가시키지 않는다. 재전송으로 받은 과거 응답이 최신 화면을 덮어쓰지 않게 한다.
5. 접수 전 일시적인 `503`은 성공 응답으로 저장하지 않는다. 커밋 여부를 모르는 타임아웃은 같은 ID로 조회 효과를 얻도록 재전송한다. 다른 명령으로 변경하려면 최신 상태를 읽고 새 ID를 쓴다.

### 오류 계약

[RFC 9457](https://www.rfc-editor.org/rfc/rfc9457)에 따라 `type, title, status, detail`을 제공한다. UI는 `code`로 분기하고 `request_id`로 서버 로그를 찾는다. 재시도 가능 여부는 `retryable`에 명시한다. 예시는 두 번째 창의 오래된 승인이다.

**Problem**
```json
{
  "type": "urn:meteg:problem:stale_revision",
  "title": "실행 상태가 변경되었습니다",
  "status": 409,
  "detail": "버전 7의 승인 요청입니다. 최신 후보와 검사 결과를 다시 확인하세요.",
  "code": "stale_revision",
  "request_id": "req-903",
  "retryable": false,
  "current_revision": "8",
  "current_candidate_id": "candidate-2"
}
```

| HTTP | 대표 코드 | 클라이언트 처리 |
|---|---|---|
| 400, 415 | `invalid_json`, `invalid_cursor`, `unsupported_media_type` | 요청 형식과 헤더를 수정한다. |
| 401, 403 | `session_expired`, `invalid_code`, `origin_denied`, `csrf_failed`, `forbidden` | 세션 만료만 재인증한다. 권한·출처 오류는 자동 반복하지 않는다. |
| 404, 410 | `not_found`, `log_expired` | 허용 범위 밖의 리소스는 존재를 밝히지 않는다. 만료된 로그는 남은 자료를 안내한다. |
| 409 | `command_conflict`, `stale_revision`, `base_changed`, `attempt_changed`, `candidate_changed`, `check_changed`, `invalid_state`, `outcome_unknown` | 최신 리소스를 읽는다. 새 버전이나 후보로 승인을 자동 전환하지 않는다. |
| 422 | `validation_failed`, `policy_mismatch` | `fields`에 담긴 오류 필드를 수정한다. 예산 단위와 정책의 소속도 확인한다. |
| 503 | `queue_full`, `recovering`, `store_busy` | `retryable=true`일 때 `Retry-After`의 초 단위 지연을 지킨다. 실행 접수 포화 중에도 취소와 조회는 허용한다. |
| 500 | `internal_error` | 추적 ID를 표시한다. 커밋 여부가 불명확하면 같은 명령 ID를 유지한다. |

공급자 HTTP 429는 `calls.http_status`와 재개 시각으로 노출한다. 이미 수락한 실행의 모델 한도 오류가 프로젝트 목록 API의 오류로 전파되지 않게 한다.

## 4. 실행 생성과 명령

### 4.1 실행 생성

`GET /projects`에서 프로젝트를 고르고 `GET /projects/p-1`에서 서버가 제공한 `base_ref`, `base_sha`, 정책 ID를 읽는다. 기준이 변경되면 `409 base_changed`로 새 확인을 요구한다. 기준 참조와 SHA를 함께 고정하고 아키텍처의 `budget`은 DB와 같은 `budget_micro_usd`로 구체화했다. 정책에는 자동 검사 또는 독립 리뷰가 하나 이상 있어야 한다.

**CreateRun** · `POST /api/v1/runs`
```json
{
  "command_id": "cmd-100",
  "project_id": "p-1",
  "goal": "금액 파서와 출력 로직을 점검하고 숫자 0이 누락되는 회귀를 수정해 줘.",
  "base_ref": "refs/heads/main",
  "base_sha": "1111111111111111111111111111111111111111",
  "policy_id": "policy-4",
  "budget_micro_usd": "2500000"
}
```

**Receipt** · `202 Accepted` · `Location: /api/v1/runs/run-42`
```json
{"command_id":"cmd-100","run_id":"run-42","revision":"1","state":"planning","effect":"created"}
```

[202의 의미](https://www.rfc-editor.org/rfc/rfc9110#section-15.3.3)는 요청이 접수됐다는 것이다. 이 설계에서는 실행 행과 초기 이벤트, 계획 의도를 저장한 뒤 응답한다. 모델 전송이나 완료 시점은 `GET /runs/run-42`와 SSE에서 확인한다. 비용 상한은 예시에서 2.50 USD며 0은 유료 호출 허용액 0이다. `deadline_ms`를 생략하면 실행별 기한을 생략하되 정책의 개별 제한은 유지한다.

### 4.2 명령의 대상과 결과

명령은 `POST /api/v1/runs/{run_id}/commands`로 보낸다. `type`과 `scope`를 먼저 구분하고 **명령별 권한**을 검사한다. `allowed_actions`는 UI 힌트다. 서버는 처리 시점에 대상과 권한을 다시 판정한다.

| 요청 | 권한 | 대상과 선행 조건 | 반영 결과 |
|---|---|---|---|
| `cancel` + `run` | run | 진행 중 또는 보류 중인 실행. 종료한 실행에는 새 취소 불가 | `202 cancellation_requested`. `cancelling`으로 변경 후 정리 완료 시 `cancelled` |
| `cancel` + `task` | run | 현재 실행의 대기·진행 작업. 현재 시도와 세대 대조 | `202 cancellation_requested`. 해당 작업 제출을 막고 자손은 대기한다. 독립된 형제는 계속 실행한다. |
| `retry_task` | run | 복구 가능한 실패·취소·반려 작업. 종료 불명 프로세스, 미확정 쓰기, 재시도 한도 초과 시 보류 | `202 retry_queued`. 원인 작업과 의존 자손만 무효화하고 새 배정 의도를 저장한다. |
| `provide_input` | run | 현재 작업과 세대에 귀속된 미해결 질문 | `202 input_recorded`. 응답 참조를 한 번 기록하고 충족된 작업을 다시 배정한다. |
| `approve` | review | 본인에게 할당된 최신 사람 검사와 현재 후보 | `200 approval_recorded` 또는 최종 수락 시 `200 accepted` |
| `reject` | review | 같은 검증 조건과 공백을 제외한 반려 사유 | `200 rejected`. 검사는 `request_changes`, 후보는 `rejected`, 실행은 `blocked`로 기록한다. |

**CancelRun**
```json
{"command_id":"cmd-101","type":"cancel","scope":"run","expected_revision":"3"}
```

**CancelTask**
```json
{
  "command_id":"cmd-102","type":"cancel","scope":"task","expected_revision":"3",
  "task_id":"task-B","expected_attempt_id":"attempt-B1","expected_generation":"1"
}
```

**RetryTask**
```json
{
  "command_id":"cmd-103","type":"retry_task","expected_revision":"4",
  "task_id":"task-B","expected_attempt_id":null,"expected_generation":"1"
}
```

**ProvideInput**
```json
{
  "command_id":"cmd-104","type":"provide_input","expected_revision":"5",
  "task_id":"task-B","input_id":"input-1","text":"빈 문자열만 제외하고 숫자 0은 유지해 주세요."
}
```

위 예시는 서로 다른 사용자 선택이다. 실행 취소 후 같은 실행에 나머지 명령을 순차로 보내지 않는다.

- **작업 취소와 재배정** — `expected_attempt_id`는 관찰한 현재 포인터를 그대로 보낸다. 포인터가 없으면 명시적인 `null`이다. 작업 단위 취소 시 `tasks.state='cancelled'`로 제출 권한을 회수한 뒤 별도로 실제 전송·프로세스의 종료를 확인한다. 확인 전에는 슬롯이나 작업 폴더를 재사용하지 않는다. 필수 작업이 빠지면 수락할 수 없다.
- **후보 무효화** — `retry_task`는 기존 시도의 세대를 대조하고 현재 시도 포인터를 해제한다. `generation`은 실제 선점 시 한 번 증가한다. `verifying`에서 후보를 비우는 경우 같은 UPDATE에서 실행도 `running` 또는 `blocked`로 변경한다. 기존 반려 이력은 그대로 둔다. 이미 `accepted`인 실행은 새 실행으로 이어간다.
- **질문 복구** — 질문과 답변은 별도 테이블 없이 `artifacts`에 저장한다. `input_id`는 질문의 산출물 ID다. `input.requested`에는 `task_id, generation, input_id`를, `input.answered`에는 질문과 답변의 산출물 ID를 기록한다. 답변 접수 시 같은 트랜잭션에서 대기 여부·사용자·세대를 확인한다. 재배정·취소 시 `input.invalidated`를 발행한다. 미해결 질문과 복구에 필요한 이벤트·파일을 삭제하지 않는다. 질문의 내용을 변경해도 도구 권한은 확대되지 않는다.

## 5. 후보 검토와 최종 수락

`GET /runs/run-42`에서 현재 후보를 찾고 `GET /candidates/candidate-2`에서 `revision`과 검증 대상의 동일 시점 정보를 읽는다. `inputs`는 `position`순, `checks`는 각 필수 검사별 최신 세대다. 이력이 남은 이전 후보도 조회할 수 있지만 `can_review`는 현재 후보의 유효한 사람 검사에만 참이다.

**Candidate**
```json
{
  "run_id":"run-42","revision":"7","candidate_id":"candidate-2","state":"checking",
  "base_sha":"1111111111111111111111111111111111111111","policy_id":"policy-4",
  "manifest_digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "environment_digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "approval_round":"2","result":{"head_sha":"2222222222222222222222222222222222222222"},
  "inputs":[
    {"task_id":"task-A","attempt_id":"attempt-A1","artifact_id":"patch-1","position":"1"},
    {"task_id":"task-B","attempt_id":"attempt-B2","artifact_id":"patch-2","position":"2"}
  ],
  "checks":[
    {"check_id":"integration","generation":"2","approval_round":"2","issuer_kind":"runner",
     "verdict":"pass","evidence_id":"receipt-31","reason":null,"can_review":false},
    {"check_id":"accept","generation":"2","approval_round":"2","issuer_kind":"human",
     "verdict":"pending","evidence_id":null,"reason":null,"can_review":true}
  ],
  "blockers":["human_pending"]
}
```

코드 후보는 `GET /candidates/{candidate_id}/diff`로 패치를 확인한다. 응답의 `manifest_digest`가 화면의 후보와 다르면 새로 읽는다. 조사 후보는 `result.report_id`로 보고서를 조회하며 diff 요청은 `409 invalid_state`다. 증거는 `GET /artifacts/{artifact_id}`로 조회한다. 승인 요청에는 `result` 안의 `head_sha` 또는 `report_id` 중 하나만 최상위 필드로 보낸다.

**ApproveCode** · `POST /api/v1/runs/run-42/commands`
```json
{
  "command_id":"cmd-201","type":"approve","expected_revision":"7",
  "candidate_id":"candidate-2","policy_id":"policy-4",
  "manifest_digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "head_sha":"2222222222222222222222222222222222222222",
  "approval_round":"2","check_id":"accept","generation":"2"
}
```

**Receipt** · 마지막 조건까지 통과한 경우
```json
{"command_id":"cmd-201","run_id":"run-42","revision":"8","state":"accepted","effect":"accepted"}
```

**RejectReport** · 별도 조사 후보에 대한 반려 예시
```json
{
  "command_id":"cmd-301","type":"reject","expected_revision":"9",
  "candidate_id":"candidate-5","policy_id":"policy-9",
  "manifest_digest":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
  "report_id":"report-5","approval_round":"1","check_id":"review-report","generation":"1",
  "reason":"0이 누락되는 입력과 실제 출력이 보고서에 없습니다."
}
```

### 두 화면이 동시에 승인할 때

```mermaid
sequenceDiagram
    participant W as 브라우저
    participant S as metegd
    participant D as SQLite
    participant T as Tauri
    W->>S: cmd-201 승인 · 버전 7
    T->>S: cmd-202 승인 · 버전 7
    S->>D: 현재 후보 · 회차 · 검사 세대 대조
    D-->>S: cmd-201 응답과 이벤트 커밋 · 버전 8
    S-->>W: 200 accepted
    S->>D: cmd-202의 예상 버전 대조
    S-->>T: 409 stale_revision · 현재 8
    W->>S: 응답 유실 시 cmd-201을 그대로 재전송
    S-->>W: 저장된 200 재사용
```

1. 서버는 현재 후보, 기준, 결과, 정책, 매니페스트, 실행 버전, 승인 회차와 최신 검사 세대를 대조한다. 요청자는 인증된 본인에게 배정된 `human/pending`만 닫을 수 있다. `issuer_id`, `verdict`, `evidence_id`를 직접 지정할 수 없다.
2. Rust가 실제 증거와 Git 상태를 확인하고 전용 `check_receipt`를 생성한다. 필수 검사가 남아 있으면 승인만 기록하고 `verifying`을 유지한다. `eligible_candidates`를 통과하면 같은 트랜잭션에서 실행과 후보를 `accepted`로 바꾼다. 수락은 기록한 로컬 후보에 한정된다.
3. 재검사를 시작하면 `approval_round`가 증가한다. 같은 SHA와 같은 후보라도 이전 승인 요청은 충돌한다. 반려는 자동으로 유료 재작업을 시작하지 않는다. 원인을 확인한 뒤 명시적인 `retry_task`로 이어간다.

## 6. 스냅샷과 SSE

### 6.1 접속과 재개 순서

1. `GET /snapshot`은 허용된 진행·보류·취소 처리 중 실행, 본인 승인 대기, `occupied_at_cursor`와 전역 `cursor`를 하나의 DB 읽기 트랜잭션에서 가져온다. 빈 DB의 커서는 `"0"`이다. 종료 이력은 `GET /runs`로 찾는다. `capacity`는 별도 측정 시점이 있는 데몬 계측값이다.
2. 클라이언트는 `GET /events?after={cursor}`에 `Accept: text/event-stream`과 세션 헤더를 보낸다. 서버는 알림 수신을 먼저 준비하고 `events.event_id > cursor`를 오름차순으로 재생한다. 알림은 DB 재조회 신호다. 구독 전에 커밋한 변경도 읽을 수 있다.
3. SSE의 `event: change`는 영속 변경이다. `id`와 `data.event_id`는 같다. 클라이언트는 대상 리소스 갱신을 등록하고 커서를 전진시킨다. 적용 전 이벤트를 잃었거나 캐시를 복구할 수 없으면 스냅샷부터 시작한다. 더 늦게 도착한 낮은 버전의 조회 응답은 무시한다.
4. 재접속 시 마지막 처리 ID를 `Last-Event-ID`로 보낸다. 헤더가 비어 있지 않으면 `after`보다 우선한다. 둘 다 없으면 0부터 요청한다. [SSE 프레임 규칙](https://html.spec.whatwg.org/multipage/server-sent-events.html#the-last-event-id-header)에 맞춰 UTF-8 조각과 여러 `data:` 줄을 모아 빈 줄에서 처리한다. 하나의 HTTP 조각 안에서 여러 이벤트가 올 수 있다.
5. `event_id`는 연속일 필요가 없다. 권한 밖의 이벤트, 삭제된 이력과 상세 로그 순번을 혼동하지 않는다. 발행자가 접근 권한을 잃으면 스트림을 닫고 클라이언트 캐시를 비운다. 같은 권한을 가진 두 창도 독립적인 읽기 커서를 유지한다.

**Snapshot** · 작업이 없는 계정의 예시
```json
{
  "cursor":"0","runs":[],"pending_reviews":[],"occupied_at_cursor":0,
  "capacity":{
    "epoch_id":"epoch-3","observed_ms":"1798340400123","hard_limit":16,"target":16,
    "occupied":0,"sending":0,"streaming":0,"queued":"0","writers":"0","checks_running":"0","recovering":false
  }
}
```

### 6.2 SSE 메시지와 갱신 범위

```text
id: 9007199254740993
event: change
data: {"event_id":"9007199254740993","run_id":"run-42","revision":"7","kind":"log.appended","refs":{"task_id":"task-B","attempt_id":"attempt-B2","through_seq":"43"}}

id: 9007199254740996
event: change
data: {"event_id":"9007199254740996","run_id":"run-42","revision":"8","kind":"run.accepted","refs":{"candidate_id":"candidate-2"}}

event: capacity
data: {"epoch_id":"epoch-3","observed_ms":"1798340430000","hard_limit":16,"target":16,"occupied":16,"sending":15,"streaming":13,"queued":"1","writers":"2","checks_running":"1","recovering":false}

```

| 이벤트 | UI 동작 |
|---|---|
| `change`의 `run.created/updated/accepted/cancelled/failed` | 다시 조회한 실행으로 목록·상세를 갱신한다. 종료한 실행은 활성 목록에서 제거한다. |
| `task.*`, `attempt.*`, `input.*` | 작업 그래프, 현재 시도, 대기 질문과 허용 동작을 다시 읽는다. |
| `call.*`, `reservation.*` | 실행 비용과 보이는 호출 목록만 갱신한다. 같은 실행의 연속 갱신은 한 번으로 모은다. |
| `candidate.*`, `check.*` | 후보·검사·대기 승인을 다시 읽는다. 이전 승인 버튼을 즉시 비활성화한다. |
| `log.appended` | 선택된 실행의 `attempt_id`별 마지막 `attempt_seq` 이후를 HTTP로 읽는다. |
| `capacity` | 상단의 최신 지표만 갱신한다. `id`가 없으며 재생 커서를 진행시키지 않는다. |
| `reset_required` | 현재 연결을 끝내고 과거 커서를 버린다. 새 스냅샷을 받은 뒤 해당 커서로 다시 연결한다. |

같은 실행 버전에서도 여러 이벤트가 생길 수 있다. 중복 처리는 `event_id`를 기준으로 하고 새로운 `kind`라면 해당 실행의 요약을 재조회한다. `change`의 `refs`는 화면의 갱신 대상만 담고 원본 프롬프트·코드·인증 정보를 담지 않는다.

**보존 기간과 느린 화면** — 커서가 실제 삭제한 범위보다 오래됐으면 `cursor_expired`, DB 최댓값보다 크면 `cursor_ahead`다. v0.0.1의 자동 삭제는 기본적으로 꺼져 있다. 삭제 하한을 복원할 수 없고 커서가 보존된 최소 ID보다 작으면 보수적으로 스냅샷부터 복구한다. 번호 사이의 공백 자체는 만료 사유가 아니다. 백업 복원 때는 기존 세션을 모두 만료시킨다.

```text
event: reset_required
data: {"reason":"cursor_expired"}

```

초기 제안으로 15초마다 `: keepalive` 주석을 보낸다. 대기 버퍼가 넘치면 `slow_consumer` 재동기화 신호를 보낸 뒤 연결을 닫는다. 전송조차 불가능할 때는 연결을 닫고 마지막 처리 ID부터 재개한다. 인증 오류는 재인증하고 일시적인 단절은 지수 지연과 임의 편차를 적용한다. SSE 해제는 실행 취소가 아니다.

## 7. 호출 이력과 비용

### 7.1 16개 병렬 호출 표시

`GET /runs/{run_id}/calls?state=in_flight`는 해당 실행의 저장된 전송 시도를 보여 준다. 대시보드 상단은 같은 데몬이 관리하는 모든 프로젝트를 합친 `Capacity`를 사용한다. 전역 집계에는 프로젝트명이나 다른 실행의 식별자를 포함하지 않는다.

| 지표 | 집계 방식 |
|---|---|
| `hard_limit` / `target` | 고정 상한 16과 운영 목표 1~16이다. 목표를 낮춰도 진행 중인 전송을 강제로 끊지 않는다. |
| `occupied_at_cursor` | 해당 DB 읽기 시점에 `calls.slot IS NOT NULL`인 행 수다. `reserved`와 `in_flight`를 포함한다. |
| `occupied` | 실시간 `ModelBroker`가 보유한 전역 허가 수다. 저장 중인 예약을 포함할 수 있다. |
| `sending` | 실제 HTTP 송신을 시작하고 본문 처리가 끝나지 않은 수다. 발송 의도만 커밋한 행은 제외한다. |
| `streaming` | 정상 헤더를 받은 뒤 아직 열려 있는 모델 응답 수다. 첫 토큰 이후의 구간은 `first_token_ns`로 별도 계산한다. |
| `queued` | 모델 전송을 기다리는 요청 수다. 선행 작업을 기다리는 DAG 노드와 사람 승인 대기는 제외한다. |
| `writers`, `checks_running` | 살아 있는 쓰기 작업과 검사 프로세스 수다. 모델 전송 한도와 별도로 관리한다. |

같은 계측 표본에서 `streaming ≤ sending ≤ occupied ≤ 16`을 지킨다. `in_flight`는 DB에 전송 의도를 남긴 시점부터 시작하므로 단순 COUNT만으로 실제 전송 수를 보여 주지 않는다. 미확정 시간 구간을 임의로 0으로 채우지 않는다.

**Call** · 전송 중인 두 번째 시도
```json
{
  "run_id":"run-42","task_id":"task-B","attempt_id":"attempt-B2","session_id":"session-8",
  "turn_id":"turn-14","call_id":"call-28","try_no":"2","provider":"mock","model":"stream",
  "state":"in_flight","slot":5,"epoch_id":"epoch-3","queued_ms":"1798340400000",
  "not_before_ms":"1798340401000","intent_ms":"1798340401005",
  "sent_ns":"2000000000","headers_ns":"2050000000","first_token_ns":"2200000000",
  "ended_ns":null,"ended_ms":null,"http_status":200,"reason":null,
  "reservation":{"state":"held","reserved_micro_usd":"40000","actual_micro_usd":null}
}
```

모델 재시도는 같은 `turn_id`에서 `try_no`와 `call_id`를 바꾼다. 작업 재배정은 `attempt_id`를 바꾼다. 작업 취소 시 실제 본문 폐기 전에는 슬롯을 비우지 않는다. 실패 후 자동 재시도 대기 동안에는 슬롯이 없다. 호출별 `reason`은 `rate_limited`, `budget_exhausted`, `timeout`, `transport_unknown` 같은 공개용 분류로 제한한다.

### 7.2 예산과 미확정액

**Costs**
```json
{
  "budget_micro_usd":"2500000","spent_micro_usd":"800000",
  "held_micro_usd":"200000","uncertain_micro_usd":"50000"
}
```

`held_micro_usd`는 DB `run_costs.held`와 같으며 `uncertain_micro_usd`를 이미 포함한다. 위 예시의 가용액은 `2,500,000 − 800,000 − 200,000 = 1,500,000 µUSD`다. 첫 예약 전에는 0을 반환한다. 미확정 호출의 실제 비용이 뒤늦게 확인되면 예약에서 확정액으로 한 번만 옮긴다. 초과 지출은 숨기지 않고 신규 예약 가능액을 0으로 제한한다.

### 7.3 로그와 증거

`GET /attempts/attempt-B2/log?after=42&limit=50`은 `attempt_seq > 42`인 조각을 오름차순으로 돌려준다. 응답이 비어 있으면 `next_after`에 요청한 값을 유지한다. `has_more`는 현재 저장된 후속 자료의 존재 여부다. 해당 시도의 종료 여부는 `Attempt.state`로 확인한다.

**LogPage**
```json
{
  "attempt_id":"attempt-B2",
  "items":[{"attempt_seq":"43","created_ms":"1798340429000","text":"금액 0 보존 검사 통과"}],
  "next_after":"43","has_more":false
}
```

로그는 UTF-8 텍스트로 이스케이프해 렌더링한다. 증거와 패치는 접근 권한과 파일 해시를 확인한 뒤 허용된 텍스트만 미리보기로 제공한다. `truncated=true`이면 전체 자료를 검토한 것으로 표시하지 않는다. `digest`와 `bytes`는 저장된 원본 기준이다. 홈 경로, 비밀값, 공급자 원문 오류와 파일 시스템 절대 경로를 반환하지 않는다.

## 8. 구현과 검증

### 8.1 Rust와 공용 UI의 경계

| 구현 위치 제안 | 책임 | 연결할 DB 관계 |
|---|---|---|
| `crates/api/src/auth.rs` | 코드 교환, 세션 만료, Host·Origin·CSRF·프로젝트 권한 검사 | 인증 세션은 데몬 메모리에서 관리하고 `commands.principal_id`에 사용자 ID만 기록 |
| `crates/api/src/runs.rs`, `commands.rs` | 요청 파싱, 명령별 권한, 오류·응답 변환 | `projects, policies, runs, commands, events, outbox` |
| `crates/runtime/src/coordinator.rs` | DAG 배정, 권한 회수, 취소와 재작업 | `tasks, dependencies, attempts, attempt_inputs, submissions, rework_counts` |
| `crates/api/src/activity.rs` | 호출 내역과 실시간 계측 결합 | `sessions, turns, calls, reservations, run_costs, quota_scopes, daemon_epochs` |
| `crates/api/src/review.rs` | 검증 대상 대조와 사람 판정 접수 | `candidates, inputs, requirements, checks, artifacts, eligible_candidates` |
| `crates/api/src/snapshot.rs`, `events.rs` | 일관된 초기 로딩, 커서 재생, 제한된 스트림 버퍼 | `events, attempt_logs, workspaces, tool_executions` |
| `apps/web/src/api/` | 공용 DTO, 명령 재전송, SSE 파서, 캐시 갱신 | 서버 API만 사용한다. Tauri 전용 상태 변경 경로를 두지 않는다. |

`crates/store`가 쓰기 트랜잭션을 담당한다. 이 버전에는 DB 테이블 추가가 필요하지 않다. 질문·답변 복구는 4.2절의 이벤트 및 산출물 보존 규칙이 전제다. `epoch_id`, `command_id`, `run_id`, `attempt_id`, `call_id`와 요청 추적 ID를 연계하되 민감한 본문을 운영 로그에서 제외한다.

### 8.2 이번 문서에서 확인한 범위

| 검증 | 관측값 |
|---|---|
| OpenAPI 구조와 내부 참조 | 17개 작업, 55개 스키마. 경로표의 메서드·경로와 일치 |
| 예시 적합성 | JSON 블록 15개와 SSE 데이터 4개 검증. 후보 유형 중복, 잘못된 버전·금액·역할 주입 등 잘못된 요청 14개 거절 |
| DB 상태 집합 | 실행·작업·시도·호출·후보·예약의 상태와 검사 발급 역할·판정 값이 DB의 8개 제약과 일치 |
| SQLite 명령 처리 모의시험 | 최초 202 재사용 및 같은 키의 다른 입력 충돌 확인. 별도 연결로 동일 버전의 서로 다른 명령을 20회 경합해 매번 한 번만 반영 |
| 커서와 로그 모의시험 | 두 작업의 로그 6개를 교차 기록하고 `2^53` 초과 순번을 JSON 문자열과 JavaScript `BigInt`로 보존 |

위 결과는 설계 문서와 임시 SQLite 검증에 해당한다. 실제 Axum 라우터, Tauri 패키지, 인증 세션, 네트워크 단절과 외부 모델을 연결한 통합 시험은 다음 구현 단계에 남아 있다.

### 8.3 제품 인수 시험

1. 서로 다른 클라이언트 세션으로 같은 실행을 연다. 한쪽의 로그아웃·탭 종료 후에도 다른 쪽의 실행과 SSE가 유지된다. 다른 Origin, 만료 코드 재사용과 권한 없는 승인은 거절된다.
2. 스냅샷 직후와 구독 직전 사이에 이벤트를 생성한다. 중복·누락 없이 재생하고 `Last-Event-ID` 우선, 만료 커서, 느린 소비자, 재시작 후 재인증을 확인한다.
3. 독립된 모델 요청 17건을 준비한다. 16개 본문이 열렸을 때 한 작업을 중지하면 본문 정리 후 대기한 요청 한 건만 진입한다. UI 두 개를 열어도 총 전송 수가 늘지 않는다.
4. 한 화면에서 재시도하는 동안 다른 화면에서 이전 시도를 취소한다. 새 시도에는 영향이 없어야 한다. 제출 권한이 만료된 작업의 뒤늦은 정산은 정확히 한 번만 기록한다.
5. 같은 후보를 두 창에서 동시에 승인한다. 검사 재실행, 기준 이동, 증거 변조, 보고서 ID 불일치 시 수락을 차단한다. 승인 응답을 유실하면 같은 명령으로 최초 상태를 복원한다.
6. 질문 생성 후 데몬을 종료하고 다시 시작한다. 미해결 입력만 복원한다. 다른 세대의 질문에 대한 응답과 중복 응답은 새 작업을 만들지 않는다.

## 9. OpenAPI 3.1 명세

아래 YAML은 [OpenAPI 3.1.0](https://spec.openapis.org/oas/v3.1.0.html)에 맞춘 구현 기준이다. `x-permission`과 `x-command-permissions`는 명령별 권한을, `x-sse-events`는 SSE 종류별 `data` 스키마를 가리킨다. 표준 코드 생성기에서 확장 필드를 해석하지 않으면 별도 검사를 추가한다. 정수 범위의 최댓값, 사용자의 소유권, 선행 상태와 같은 런타임 조건은 서버가 검증한다.

저장소 루트에서 다음 명령으로 명세만 추출할 수 있다. 두 번째 명령에는 `openapi-spec-validator`가 필요하다. 구조 검사는 위의 경합·네트워크 시험과 별개다.

```sh
doc=docs/design/2026-12-27-api-design-v0.0.1.md
out=$(mktemp --suffix=.yaml)
awk '/^```yaml$/ { emit=1; next } /^```$/ && emit { exit } emit' "$doc" > "$out"
openapi-spec-validator "$out"
```

<details>
<summary>OpenAPI YAML 전체 보기</summary>

```yaml
openapi: "3.1.0"
info:
  title: "Meteg local API"
  version: "0.0.1"
servers: [{"url": "/api/v1"}]
security: [{"MetegSession": []}]
paths:
  /auth/exchange:
    post:
      operationId: "exchangeCode"
      summary: "일회용 코드 교환"
      x-permission: "bootstrap"
      security: []
      requestBody:
        required: true
        content: {"application/json": {"schema": {"$ref": "#/components/schemas/Exchange"}}}
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/ClientSession"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /auth/logout:
    post:
      operationId: "logout"
      summary: "현재 클라이언트 세션 종료"
      x-permission: "authenticated"
      security: [{"MetegSession": [], "Csrf": []}]
      responses: {"204": {"description": "세션 종료"}, "default": {"$ref": "#/components/responses/Failure"}}
  /projects:
    get:
      operationId: "listProjects"
      summary: "등록된 프로젝트"
      x-permission: "read"
      parameters: [{"$ref": "#/components/parameters/Cursor"}, {"$ref": "#/components/parameters/Limit"}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/ProjectPage"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /projects/{project_id}:
    get:
      operationId: "getProject"
      summary: "기준 커밋과 정책 선택지"
      x-permission: "read"
      parameters: [{"name": "project_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/ProjectDetail"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /snapshot:
    get:
      operationId: "getSnapshot"
      summary: "현재 작업과 전역 커서"
      x-permission: "read"
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/Snapshot"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /events:
    get:
      operationId: "streamEvents"
      summary: "변경 이벤트와 실시간 계측 구독"
      x-permission: "read"
      parameters: [{"$ref": "#/components/parameters/After"}, {"$ref": "#/components/parameters/LastEvent"}]
      responses:
        "200":
          description: "처리 완료"
          content: {"text/event-stream": {"schema": {"type": "string"}}}
          x-sse-events:
            change: {"$ref": "#/components/schemas/Change"}
            reset_required: {"$ref": "#/components/schemas/Reset"}
            capacity: {"$ref": "#/components/schemas/Capacity"}
        default: {"$ref": "#/components/responses/Failure"}
  /runs:
    get:
      operationId: "listRuns"
      summary: "실행 이력"
      x-permission: "read"
      parameters: [{"$ref": "#/components/parameters/Project"}, {"$ref": "#/components/parameters/RunState"}, {"$ref": "#/components/parameters/Cursor"}, {"$ref": "#/components/parameters/Limit"}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/RunPage"}}}
        default: {"$ref": "#/components/responses/Failure"}
    post:
      operationId: "createRun"
      summary: "실행 만들기"
      x-permission: "run"
      security: [{"MetegSession": [], "Csrf": []}]
      requestBody:
        required: true
        content: {"application/json": {"schema": {"$ref": "#/components/schemas/CreateRun"}}}
      responses:
        "202":
          description: "비동기 작업 접수"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/Receipt"}}}
          headers: {"Location": {"schema": {"type": "string", "format": "uri-reference"}}}
        "409": {"$ref": "#/components/responses/Conflict"}
        default: {"$ref": "#/components/responses/Failure"}
  /runs/{run_id}:
    get:
      operationId: "getRun"
      summary: "실행과 작업 그래프"
      x-permission: "read"
      parameters: [{"name": "run_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/RunDetail"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /runs/{run_id}/commands:
    post:
      operationId: "submitCommand"
      summary: "실행 제어 및 사람 검토"
      x-permission: "run | review"
      parameters: [{"name": "run_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}]
      security: [{"MetegSession": [], "Csrf": []}]
      requestBody: {"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Command"}}}}
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/Receipt"}}}
        "202":
          description: "비동기 작업 접수"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/Receipt"}}}
        "409": {"$ref": "#/components/responses/Conflict"}
        default: {"$ref": "#/components/responses/Failure"}
      x-command-permissions: {"cancel": "run", "retry_task": "run", "provide_input": "run", "approve": "review", "reject": "review"}
  /runs/{run_id}/calls:
    get:
      operationId: "listCalls"
      summary: "모델 전송 시도와 비용"
      x-permission: "read"
      parameters: [{"name": "run_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}, {"$ref": "#/components/parameters/CallState"}, {"$ref": "#/components/parameters/Cursor"}, {"$ref": "#/components/parameters/Limit"}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/CallPage"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /tasks/{task_id}/attempts:
    get:
      operationId: "listAttempts"
      summary: "작업의 시도 이력"
      x-permission: "read"
      parameters: [{"name": "task_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}, {"$ref": "#/components/parameters/Cursor"}, {"$ref": "#/components/parameters/Limit"}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/AttemptPage"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /attempts/{attempt_id}:
    get:
      operationId: "getAttempt"
      summary: "시도, 도구 실행 및 작업 공간"
      x-permission: "read"
      parameters: [{"name": "attempt_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/AttemptDetail"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /attempts/{attempt_id}/log:
    get:
      operationId: "getAttemptLog"
      summary: "시도별 로그 조회"
      x-permission: "read"
      parameters: [{"name": "attempt_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}, {"$ref": "#/components/parameters/After"}, {"$ref": "#/components/parameters/Limit"}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/LogPage"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /candidates/{candidate_id}:
    get:
      operationId: "getCandidate"
      summary: "후보와 검사 현황"
      x-permission: "read"
      parameters: [{"name": "candidate_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/Candidate"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /candidates/{candidate_id}/diff:
    get:
      operationId: "getDiff"
      summary: "변경 후보의 패치 미리보기"
      x-permission: "read"
      parameters: [{"name": "candidate_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/Diff"}}}
        default: {"$ref": "#/components/responses/Failure"}
  /artifacts/{artifact_id}:
    get:
      operationId: "getArtifact"
      summary: "접근이 허용된 산출물 미리보기"
      x-permission: "read"
      parameters: [{"name": "artifact_id", "in": "path", "required": true, "schema": {"$ref": "#/components/schemas/Id"}}]
      responses:
        "200":
          description: "처리 완료"
          content: {"application/json": {"schema": {"$ref": "#/components/schemas/Artifact"}}}
        default: {"$ref": "#/components/responses/Failure"}
components:
  securitySchemes:
    MetegSession: {"type": "apiKey", "in": "header", "name": "X-Meteg-Session"}
    Csrf: {"type": "apiKey", "in": "header", "name": "X-CSRF-Token"}
  parameters:
    Cursor: {"name": "cursor", "in": "query", "required": false, "schema": {"$ref": "#/components/schemas/Cursor"}}
    Limit:
      name: "limit"
      in: "query"
      required: false
      schema: {"type": "integer", "minimum": 1, "maximum": 100, "default": 50}
    After:
      name: "after"
      in: "query"
      required: false
      schema: {"$ref": "#/components/schemas/U63", "default": "0"}
    LastEvent:
      name: "Last-Event-ID"
      in: "header"
      required: false
      schema: {"$ref": "#/components/schemas/U63"}
    CallState: {"name": "state", "in": "query", "required": false, "schema": {"$ref": "#/components/schemas/CallState"}}
    RunState: {"name": "state", "in": "query", "required": false, "schema": {"$ref": "#/components/schemas/RunState"}}
    Project: {"name": "project_id", "in": "query", "required": false, "schema": {"$ref": "#/components/schemas/Id"}}
  responses:
    Failure:
      description: "요청 실패"
      headers: {"Retry-After": {"description": "재시도 가능 시 최소 대기 초", "schema": {"type": "integer", "minimum": 0}}}
      content: {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}
    Conflict:
      description: "명령 ID, 버전 또는 대상 충돌"
      content: {"application/problem+json": {"schema": {"$ref": "#/components/schemas/Problem"}}}
  schemas:
    Id: {"type": "string", "pattern": "^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$"}
    U63:
      type: "string"
      pattern: "^(0|[1-9][0-9]{0,18})$"
      description: "서버가 0~9223372036854775807 범위를 확인한다."
    Cursor: {"type": "string", "minLength": 1, "maxLength": 1024}
    GitSha: {"type": "string", "pattern": "^([0-9a-f]{40}|[0-9a-f]{64})$"}
    Digest: {"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"}
    RunState:
      type: "string"
      enum: ["planning", "running", "integrating", "verifying", "blocked", "cancelling", "cancelled", "failed", "accepted"]
    TaskState: {"type": "string", "enum": ["waiting", "ready", "running", "submitted", "blocked", "cancelled", "failed"]}
    AttemptState: {"type": "string", "enum": ["leased", "executing", "submitted", "failed", "cancelled", "unknown"]}
    CallState:
      type: "string"
      enum: ["queued", "reserved", "in_flight", "succeeded", "failed", "cancelled", "interrupted", "unknown"]
    CandidateState: {"type": "string", "enum": ["built", "checking", "accepted", "rejected", "superseded"]}
    IssuerKind: {"type": "string", "enum": ["runner", "reviewer", "human"]}
    Verdict:
      type: "string"
      enum: ["pending", "pass", "fail", "request_changes", "inconclusive", "error", "skipped", "cancelled"]
    ReservationState: {"type": "string", "enum": ["held", "uncertain", "settled", "released"]}
    Exchange:
      type: "object"
      additionalProperties: false
      required: ["code"]
      properties: {"code": {"type": "string", "minLength": 1, "maxLength": 512}}
    ClientSession:
      type: "object"
      additionalProperties: false
      required: ["session_token", "csrf_token", "expires_ms", "permissions"]
      properties:
        session_token: {"type": "string", "minLength": 1}
        csrf_token: {"type": "string", "minLength": 1}
        expires_ms: {"$ref": "#/components/schemas/U63"}
        permissions: {"type": "array", "items": {"type": "string", "enum": ["read", "run", "review"]}}
    Project:
      type: "object"
      additionalProperties: false
      required: ["project_id", "name"]
      properties: {"project_id": {"$ref": "#/components/schemas/Id"}, "name": {"type": "string", "minLength": 1}}
    ProjectPage:
      type: "object"
      additionalProperties: false
      required: ["items", "next_cursor"]
      properties:
        items: {"type": "array", "items": {"$ref": "#/components/schemas/Project"}}
        next_cursor: {"anyOf": [{"$ref": "#/components/schemas/Cursor"}, {"type": "null"}]}
    Policy:
      type: "object"
      additionalProperties: false
      required: ["policy_id", "version", "required_checks"]
      properties:
        policy_id: {"$ref": "#/components/schemas/Id"}
        version: {"$ref": "#/components/schemas/U63"}
        required_checks:
          type: "array"
          items:
            type: "object"
            additionalProperties: false
            required: ["check_id", "issuer_kind", "description"]
            properties:
              check_id: {"$ref": "#/components/schemas/Id"}
              issuer_kind: {"$ref": "#/components/schemas/IssuerKind"}
              description: {"type": "string", "minLength": 1}
    ProjectDetail:
      type: "object"
      additionalProperties: false
      required: ["project", "base_ref", "base_sha", "policies"]
      properties:
        project: {"$ref": "#/components/schemas/Project"}
        base_ref: {"type": "string", "minLength": 1}
        base_sha: {"$ref": "#/components/schemas/GitSha"}
        policies: {"type": "array", "items": {"$ref": "#/components/schemas/Policy"}}
    CreateRun:
      type: "object"
      additionalProperties: false
      required: ["command_id", "project_id", "goal", "base_ref", "base_sha", "policy_id", "budget_micro_usd"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        project_id: {"$ref": "#/components/schemas/Id"}
        goal: {"type": "string", "minLength": 1, "maxLength": 16384}
        base_ref: {"type": "string", "minLength": 1, "maxLength": 512}
        base_sha: {"$ref": "#/components/schemas/GitSha"}
        policy_id: {"$ref": "#/components/schemas/Id"}
        budget_micro_usd: {"$ref": "#/components/schemas/U63"}
        deadline_ms: {"$ref": "#/components/schemas/U63"}
    Costs:
      type: "object"
      additionalProperties: false
      required: ["budget_micro_usd", "held_micro_usd", "uncertain_micro_usd", "spent_micro_usd"]
      properties:
        budget_micro_usd: {"$ref": "#/components/schemas/U63"}
        held_micro_usd: {"$ref": "#/components/schemas/U63"}
        uncertain_micro_usd: {"$ref": "#/components/schemas/U63"}
        spent_micro_usd: {"$ref": "#/components/schemas/U63"}
      description: "held_micro_usd는 uncertain_micro_usd를 포함한다."
    RunSummary:
      type: "object"
      additionalProperties: false
      required: ["run_id", "project_id", "goal", "base_ref", "base_sha", "policy_id", "state", "revision", "current_candidate_id", "blocked_reason", "costs", "created_ms", "updated_ms", "deadline_ms"]
      properties:
        run_id: {"$ref": "#/components/schemas/Id"}
        project_id: {"$ref": "#/components/schemas/Id"}
        goal: {"type": "string", "minLength": 1}
        base_ref: {"type": "string", "minLength": 1}
        base_sha: {"$ref": "#/components/schemas/GitSha"}
        policy_id: {"$ref": "#/components/schemas/Id"}
        state: {"$ref": "#/components/schemas/RunState"}
        revision: {"$ref": "#/components/schemas/U63"}
        current_candidate_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        blocked_reason: {"anyOf": [{"type": "string", "minLength": 1}, {"type": "null"}]}
        costs: {"$ref": "#/components/schemas/Costs"}
        created_ms: {"$ref": "#/components/schemas/U63"}
        updated_ms: {"$ref": "#/components/schemas/U63"}
        deadline_ms: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
    RunPage:
      type: "object"
      additionalProperties: false
      required: ["items", "next_cursor"]
      properties:
        items: {"type": "array", "items": {"$ref": "#/components/schemas/RunSummary"}}
        next_cursor: {"anyOf": [{"$ref": "#/components/schemas/Cursor"}, {"type": "null"}]}
    Capacity:
      type: "object"
      additionalProperties: false
      required: ["epoch_id", "observed_ms", "hard_limit", "target", "occupied", "sending", "streaming", "queued", "writers", "checks_running", "recovering"]
      properties:
        epoch_id: {"$ref": "#/components/schemas/Id"}
        observed_ms: {"$ref": "#/components/schemas/U63"}
        hard_limit: {"type": "integer", "const": 16}
        target: {"type": "integer", "minimum": 1, "maximum": 16}
        occupied: {"type": "integer", "minimum": 0, "maximum": 16}
        sending: {"type": "integer", "minimum": 0, "maximum": 16}
        streaming: {"type": "integer", "minimum": 0, "maximum": 16}
        queued: {"$ref": "#/components/schemas/U63"}
        writers: {"$ref": "#/components/schemas/U63"}
        checks_running: {"$ref": "#/components/schemas/U63"}
        recovering: {"type": "boolean"}
      description: "같은 관측 시점에 streaming ≤ sending ≤ occupied ≤ 16이어야 한다."
    PendingReview:
      type: "object"
      additionalProperties: false
      required: ["run_id", "candidate_id", "check_id", "generation", "approval_round"]
      properties:
        run_id: {"$ref": "#/components/schemas/Id"}
        candidate_id: {"$ref": "#/components/schemas/Id"}
        check_id: {"$ref": "#/components/schemas/Id"}
        generation: {"$ref": "#/components/schemas/U63"}
        approval_round: {"$ref": "#/components/schemas/U63"}
    Snapshot:
      type: "object"
      additionalProperties: false
      required: ["cursor", "runs", "pending_reviews", "occupied_at_cursor", "capacity"]
      properties:
        cursor: {"$ref": "#/components/schemas/U63"}
        runs: {"type": "array", "items": {"$ref": "#/components/schemas/RunSummary"}}
        pending_reviews: {"type": "array", "items": {"$ref": "#/components/schemas/PendingReview"}}
        occupied_at_cursor: {"type": "integer", "minimum": 0, "maximum": 16}
        capacity: {"$ref": "#/components/schemas/Capacity"}
    InputRequest:
      type: "object"
      additionalProperties: false
      required: ["input_id", "task_id", "prompt"]
      properties:
        input_id: {"$ref": "#/components/schemas/Id"}
        task_id: {"$ref": "#/components/schemas/Id"}
        prompt: {"type": "string", "minLength": 1}
      description: "질문 산출물의 ID는 입력 요청을 식별한다."
    Task:
      type: "object"
      additionalProperties: false
      required: ["task_id", "role", "goal", "state", "parent_ids", "current_attempt_id", "generation", "allowed_actions"]
      properties:
        task_id: {"$ref": "#/components/schemas/Id"}
        role: {"type": "string", "minLength": 1}
        goal: {"type": "string", "minLength": 1}
        state: {"$ref": "#/components/schemas/TaskState"}
        parent_ids: {"type": "array", "items": {"$ref": "#/components/schemas/Id"}}
        current_attempt_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        generation: {"$ref": "#/components/schemas/U63"}
        allowed_actions: {"type": "array", "items": {"type": "string", "enum": ["cancel", "retry_task"]}}
    RunDetail:
      type: "object"
      additionalProperties: false
      required: ["run", "tasks", "pending_inputs", "allowed_actions"]
      properties:
        run: {"$ref": "#/components/schemas/RunSummary"}
        tasks: {"type": "array", "items": {"$ref": "#/components/schemas/Task"}}
        pending_inputs: {"type": "array", "items": {"$ref": "#/components/schemas/InputRequest"}}
        allowed_actions:
          type: "array"
          items: {"type": "string", "enum": ["cancel", "retry_task", "provide_input", "approve", "reject"]}
    Attempt:
      type: "object"
      additionalProperties: false
      required: ["attempt_id", "run_id", "task_id", "generation", "state", "started_ms", "ended_ms"]
      properties:
        attempt_id: {"$ref": "#/components/schemas/Id"}
        run_id: {"$ref": "#/components/schemas/Id"}
        task_id: {"$ref": "#/components/schemas/Id"}
        generation: {"$ref": "#/components/schemas/U63"}
        state: {"$ref": "#/components/schemas/AttemptState"}
        started_ms: {"$ref": "#/components/schemas/U63"}
        ended_ms: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
    AttemptPage:
      type: "object"
      additionalProperties: false
      required: ["items", "next_cursor"]
      properties:
        items: {"type": "array", "items": {"$ref": "#/components/schemas/Attempt"}}
        next_cursor: {"anyOf": [{"$ref": "#/components/schemas/Cursor"}, {"type": "null"}]}
    AttemptDetail:
      type: "object"
      additionalProperties: false
      required: ["attempt", "session_ids", "workspaces", "tools", "submission_artifact_id"]
      properties:
        attempt: {"$ref": "#/components/schemas/Attempt"}
        session_ids: {"type": "array", "items": {"$ref": "#/components/schemas/Id"}}
        workspaces:
          type: "array"
          items:
            type: "object"
            additionalProperties: false
            required: ["workspace_id", "mode", "state"]
            properties:
              workspace_id: {"$ref": "#/components/schemas/Id"}
              mode: {"type": "string", "enum": ["read", "write", "integrate", "check"]}
              state: {"type": "string", "enum": ["preparing", "active", "quarantined", "released"]}
        tools:
          type: "array"
          items:
            type: "object"
            additionalProperties: false
            required: ["tool_execution_id", "tool_name", "state", "exit_code", "result_id"]
            properties:
              tool_execution_id: {"$ref": "#/components/schemas/Id"}
              tool_name: {"type": "string", "minLength": 1}
              state:
                type: "string"
                enum: ["prepared", "running", "succeeded", "failed", "cancelled", "unknown"]
              exit_code: {"anyOf": [{"type": "integer", "format": "int32"}, {"type": "null"}]}
              result_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        submission_artifact_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
    LogPage:
      type: "object"
      additionalProperties: false
      required: ["attempt_id", "items", "next_after", "has_more"]
      properties:
        attempt_id: {"$ref": "#/components/schemas/Id"}
        items:
          type: "array"
          items:
            type: "object"
            additionalProperties: false
            required: ["attempt_seq", "created_ms", "text"]
            properties:
              attempt_seq: {"$ref": "#/components/schemas/U63"}
              created_ms: {"$ref": "#/components/schemas/U63"}
              text: {"type": "string", "minLength": 0}
        next_after: {"$ref": "#/components/schemas/U63"}
        has_more: {"type": "boolean"}
    Reservation:
      type: "object"
      additionalProperties: false
      required: ["state", "reserved_micro_usd", "actual_micro_usd"]
      properties:
        state: {"$ref": "#/components/schemas/ReservationState"}
        reserved_micro_usd: {"$ref": "#/components/schemas/U63"}
        actual_micro_usd: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
      description: "settled 상태에서만 actual_micro_usd가 있다."
    Call:
      type: "object"
      additionalProperties: false
      required: ["call_id", "turn_id", "try_no", "session_id", "attempt_id", "task_id", "run_id", "provider", "model", "state", "slot", "epoch_id", "queued_ms", "not_before_ms", "intent_ms", "sent_ns", "headers_ns", "first_token_ns", "ended_ns", "ended_ms", "http_status", "reason", "reservation"]
      properties:
        call_id: {"$ref": "#/components/schemas/Id"}
        turn_id: {"$ref": "#/components/schemas/Id"}
        try_no: {"$ref": "#/components/schemas/U63"}
        session_id: {"$ref": "#/components/schemas/Id"}
        attempt_id: {"$ref": "#/components/schemas/Id"}
        task_id: {"$ref": "#/components/schemas/Id"}
        run_id: {"$ref": "#/components/schemas/Id"}
        provider: {"type": "string", "minLength": 1}
        model: {"type": "string", "minLength": 1}
        state: {"$ref": "#/components/schemas/CallState"}
        slot: {"anyOf": [{"type": "integer", "minimum": 1, "maximum": 16}, {"type": "null"}]}
        epoch_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        queued_ms: {"$ref": "#/components/schemas/U63"}
        not_before_ms: {"$ref": "#/components/schemas/U63"}
        intent_ms: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
        sent_ns: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
        headers_ns: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
        first_token_ns: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
        ended_ns: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
        ended_ms: {"anyOf": [{"$ref": "#/components/schemas/U63"}, {"type": "null"}]}
        http_status: {"anyOf": [{"type": "integer", "minimum": 100, "maximum": 599}, {"type": "null"}]}
        reason: {"anyOf": [{"type": "string", "minLength": 1}, {"type": "null"}]}
        reservation: {"anyOf": [{"$ref": "#/components/schemas/Reservation"}, {"type": "null"}]}
    CallPage:
      type: "object"
      additionalProperties: false
      required: ["items", "next_cursor"]
      properties:
        items: {"type": "array", "items": {"$ref": "#/components/schemas/Call"}}
        next_cursor: {"anyOf": [{"$ref": "#/components/schemas/Cursor"}, {"type": "null"}]}
    Check:
      type: "object"
      additionalProperties: false
      required: ["check_id", "generation", "approval_round", "issuer_kind", "verdict", "reason", "evidence_id", "can_review"]
      properties:
        check_id: {"$ref": "#/components/schemas/Id"}
        generation: {"$ref": "#/components/schemas/U63"}
        approval_round: {"$ref": "#/components/schemas/U63"}
        issuer_kind: {"$ref": "#/components/schemas/IssuerKind"}
        verdict: {"$ref": "#/components/schemas/Verdict"}
        reason: {"anyOf": [{"type": "string", "minLength": 1}, {"type": "null"}]}
        evidence_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        can_review: {"type": "boolean"}
    CandidateInput:
      type: "object"
      additionalProperties: false
      required: ["task_id", "attempt_id", "artifact_id", "position"]
      properties:
        task_id: {"$ref": "#/components/schemas/Id"}
        attempt_id: {"$ref": "#/components/schemas/Id"}
        artifact_id: {"$ref": "#/components/schemas/Id"}
        position: {"$ref": "#/components/schemas/U63"}
    Result:
      oneOf: [{"type": "object", "additionalProperties": false, "required": ["head_sha"], "properties": {"head_sha": {"$ref": "#/components/schemas/GitSha"}}}, {"type": "object", "additionalProperties": false, "required": ["report_id"], "properties": {"report_id": {"$ref": "#/components/schemas/Id"}}}]
    Candidate:
      type: "object"
      additionalProperties: false
      required: ["candidate_id", "run_id", "revision", "state", "base_sha", "policy_id", "manifest_digest", "environment_digest", "approval_round", "result", "inputs", "checks", "blockers"]
      properties:
        candidate_id: {"$ref": "#/components/schemas/Id"}
        run_id: {"$ref": "#/components/schemas/Id"}
        revision: {"$ref": "#/components/schemas/U63"}
        state: {"$ref": "#/components/schemas/CandidateState"}
        base_sha: {"$ref": "#/components/schemas/GitSha"}
        policy_id: {"$ref": "#/components/schemas/Id"}
        manifest_digest: {"$ref": "#/components/schemas/Digest"}
        environment_digest: {"$ref": "#/components/schemas/Digest"}
        approval_round: {"$ref": "#/components/schemas/U63"}
        result: {"$ref": "#/components/schemas/Result"}
        inputs: {"type": "array", "items": {"$ref": "#/components/schemas/CandidateInput"}}
        checks: {"type": "array", "items": {"$ref": "#/components/schemas/Check"}}
        blockers: {"type": "array", "items": {"type": "string", "minLength": 1}}
    Diff:
      type: "object"
      additionalProperties: false
      required: ["candidate_id", "manifest_digest", "patch", "truncated"]
      properties:
        candidate_id: {"$ref": "#/components/schemas/Id"}
        manifest_digest: {"$ref": "#/components/schemas/Digest"}
        patch: {"type": "string", "minLength": 0}
        truncated: {"type": "boolean"}
    Artifact:
      type: "object"
      additionalProperties: false
      required: ["artifact_id", "run_id", "kind", "digest", "bytes", "preview", "truncated"]
      properties:
        artifact_id: {"$ref": "#/components/schemas/Id"}
        run_id: {"$ref": "#/components/schemas/Id"}
        kind: {"type": "string", "minLength": 1}
        digest: {"$ref": "#/components/schemas/Digest"}
        bytes: {"$ref": "#/components/schemas/U63"}
        preview: {"type": "string", "minLength": 0}
        truncated: {"type": "boolean"}
    CancelRun:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "scope"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "cancel"}
        scope: {"type": "string", "const": "run"}
    CancelTask:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "scope", "task_id", "expected_attempt_id", "expected_generation"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "cancel"}
        scope: {"type": "string", "const": "task"}
        task_id: {"$ref": "#/components/schemas/Id"}
        expected_attempt_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        expected_generation: {"$ref": "#/components/schemas/U63"}
    RetryTask:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "task_id", "expected_attempt_id", "expected_generation"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "retry_task"}
        task_id: {"$ref": "#/components/schemas/Id"}
        expected_attempt_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        expected_generation: {"$ref": "#/components/schemas/U63"}
    ProvideInput:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "input_id", "task_id", "text"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "provide_input"}
        input_id: {"$ref": "#/components/schemas/Id"}
        task_id: {"$ref": "#/components/schemas/Id"}
        text: {"type": "string", "minLength": 1, "maxLength": 16384}
    ApproveCode:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "candidate_id", "policy_id", "manifest_digest", "approval_round", "check_id", "generation", "head_sha"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "approve"}
        candidate_id: {"$ref": "#/components/schemas/Id"}
        policy_id: {"$ref": "#/components/schemas/Id"}
        manifest_digest: {"$ref": "#/components/schemas/Digest"}
        approval_round: {"$ref": "#/components/schemas/U63"}
        check_id: {"$ref": "#/components/schemas/Id"}
        generation: {"$ref": "#/components/schemas/U63"}
        head_sha: {"$ref": "#/components/schemas/GitSha"}
      description: "현재 사용자에게 배정된 최신 human 검사만 허용한다."
    ApproveReport:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "candidate_id", "policy_id", "manifest_digest", "approval_round", "check_id", "generation", "report_id"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "approve"}
        candidate_id: {"$ref": "#/components/schemas/Id"}
        policy_id: {"$ref": "#/components/schemas/Id"}
        manifest_digest: {"$ref": "#/components/schemas/Digest"}
        approval_round: {"$ref": "#/components/schemas/U63"}
        check_id: {"$ref": "#/components/schemas/Id"}
        generation: {"$ref": "#/components/schemas/U63"}
        report_id: {"$ref": "#/components/schemas/Id"}
      description: "현재 사용자에게 배정된 최신 human 검사만 허용한다."
    RejectCode:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "candidate_id", "policy_id", "manifest_digest", "approval_round", "check_id", "generation", "head_sha", "reason"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "reject"}
        candidate_id: {"$ref": "#/components/schemas/Id"}
        policy_id: {"$ref": "#/components/schemas/Id"}
        manifest_digest: {"$ref": "#/components/schemas/Digest"}
        approval_round: {"$ref": "#/components/schemas/U63"}
        check_id: {"$ref": "#/components/schemas/Id"}
        generation: {"$ref": "#/components/schemas/U63"}
        head_sha: {"$ref": "#/components/schemas/GitSha"}
        reason: {"type": "string", "minLength": 1, "maxLength": 2048}
      description: "현재 사용자에게 배정된 최신 human 검사만 허용한다."
    RejectReport:
      type: "object"
      additionalProperties: false
      required: ["command_id", "expected_revision", "type", "candidate_id", "policy_id", "manifest_digest", "approval_round", "check_id", "generation", "report_id", "reason"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        expected_revision: {"$ref": "#/components/schemas/U63"}
        type: {"type": "string", "const": "reject"}
        candidate_id: {"$ref": "#/components/schemas/Id"}
        policy_id: {"$ref": "#/components/schemas/Id"}
        manifest_digest: {"$ref": "#/components/schemas/Digest"}
        approval_round: {"$ref": "#/components/schemas/U63"}
        check_id: {"$ref": "#/components/schemas/Id"}
        generation: {"$ref": "#/components/schemas/U63"}
        report_id: {"$ref": "#/components/schemas/Id"}
        reason: {"type": "string", "minLength": 1, "maxLength": 2048}
      description: "현재 사용자에게 배정된 최신 human 검사만 허용한다."
    Command:
      oneOf: [{"$ref": "#/components/schemas/CancelRun"}, {"$ref": "#/components/schemas/CancelTask"}, {"$ref": "#/components/schemas/RetryTask"}, {"$ref": "#/components/schemas/ProvideInput"}, {"$ref": "#/components/schemas/ApproveCode"}, {"$ref": "#/components/schemas/ApproveReport"}, {"$ref": "#/components/schemas/RejectCode"}, {"$ref": "#/components/schemas/RejectReport"}]
      description: "type과 cancel.scope 또는 head_sha/report_id로 변형을 구분한다."
    Receipt:
      type: "object"
      additionalProperties: false
      required: ["command_id", "run_id", "revision", "state", "effect"]
      properties:
        command_id: {"$ref": "#/components/schemas/Id"}
        run_id: {"$ref": "#/components/schemas/Id"}
        revision: {"$ref": "#/components/schemas/U63"}
        state: {"$ref": "#/components/schemas/RunState"}
        effect:
          type: "string"
          enum: ["created", "cancellation_requested", "retry_queued", "input_recorded", "approval_recorded", "accepted", "rejected"]
    Problem:
      type: "object"
      additionalProperties: false
      required: ["type", "title", "status", "detail", "code", "request_id", "retryable"]
      properties:
        type: {"type": "string", "format": "uri-reference"}
        title: {"type": "string", "minLength": 1}
        status: {"type": "integer", "minimum": 400, "maximum": 599}
        detail: {"type": "string", "minLength": 1}
        code: {"type": "string", "minLength": 1}
        request_id: {"$ref": "#/components/schemas/Id"}
        retryable: {"type": "boolean"}
        current_revision: {"$ref": "#/components/schemas/U63"}
        current_candidate_id: {"anyOf": [{"$ref": "#/components/schemas/Id"}, {"type": "null"}]}
        fields: {"type": "array", "items": {"type": "string", "minLength": 1}}
    Change:
      type: "object"
      additionalProperties: false
      required: ["event_id", "run_id", "revision", "kind", "refs"]
      properties:
        event_id: {"$ref": "#/components/schemas/U63"}
        run_id: {"$ref": "#/components/schemas/Id"}
        revision: {"$ref": "#/components/schemas/U63"}
        kind: {"type": "string", "minLength": 1}
        refs:
          type: "object"
          additionalProperties: false
          properties:
            task_id: {"$ref": "#/components/schemas/Id"}
            attempt_id: {"$ref": "#/components/schemas/Id"}
            candidate_id: {"$ref": "#/components/schemas/Id"}
            call_id: {"$ref": "#/components/schemas/Id"}
            through_seq: {"$ref": "#/components/schemas/U63"}
    Reset:
      type: "object"
      additionalProperties: false
      required: ["reason"]
      properties: {"reason": {"type": "string", "enum": ["cursor_expired", "cursor_ahead", "slow_consumer"]}}
```

</details>
