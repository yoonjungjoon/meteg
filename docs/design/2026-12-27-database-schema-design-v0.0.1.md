# Meteg 데이터베이스 스키마 설계 v0.0.1

2026-12-27 · 설계 초안 · Rust `metegd` / `rusqlite` / SQLite\
[전체 아키텍처](../../ARCHITECTURE.md) · [구현 계획](../../IMPLEMENTATION.md) · [작업 분배와 수락](2026-12-27-agent-orchestration-design-v0.0.1.md) · [기존 SQLite 실험](../../experiments/acceptance/README.md)

**한 사용자의 여러 프로젝트를 로컬 SQLite 파일 하나에 저장한다.** Rust 데몬이 배정·비용·검증의 쓰기 권한을 갖는다. 브라우저와 Tauri는 동일한 HTTP API와 이벤트 스트림을 사용한다. 각 창의 선택, 스크롤, 패널 배치는 로컬 UI 상태로 둔다.

| 설계에서 답해야 할 질문 | 판단 근거 |
|---|---|
| 두 화면에서 동시에 승인하면 몇 번 반영되는가 | `commands`의 사용자별 명령 키와 `runs.revision`의 조건부 변경 |
| 지금 누가 작업 결과를 제출할 수 있는가 | `tasks.current_attempt_id`, `generation`, 임대 소유자와 `attempt_inputs` |
| 17번째 요청은 어디에서 기다리는가 | `calls.queued`와 Rust의 공용 대기열. 1~16번 슬롯은 예약과 전송 구간에만 사용 |
| 전송 직후 죽었을 때 재시도해도 되는가 | `calls`의 전송 의도, `reservations`의 정산 상태, `outbox`의 전달 이력 |
| 지금 이 후보를 수락할 수 있는가 | `eligible_candidates`가 현재 입력·정책·최신 검사·사람 승인 회차를 대조 |
| UI가 끊긴 동안 무엇이 바뀌었는가 | `events.event_id` 이후를 재생하고 시도별 로그는 `attempt_seq`로 복구 |

[관계도](#1-관계와-소유권) · [저장 규칙](#2-저장-규칙) · [스키마](#3-실행-가능한-스키마) · [쓰기 절차](#4-쓰기-절차와-경합-처리) · [복구](#5-재시작과-운영) · [검증](#6-검증과-적용-순서)

## 1. 관계와 소유권

```mermaid
erDiagram
    projects ||--o{ runs : owns
    policies ||--o{ runs : governs
    policies ||--|{ requirements : specifies
    runs ||--o{ tasks : contains
    tasks ||--o{ dependencies : child
    tasks ||--o{ dependencies : parent
    tasks ||--o{ attempts : retries
    attempts ||--o{ attempt_inputs : reads
    attempts ||--o| submissions : produces
    submissions ||--o{ attempt_inputs : supplies
    runs ||--o{ sessions : contains
    sessions ||--o{ turns : orders
    attempts ||--o{ turns : requests
    turns ||--o{ calls : tries
    calls ||--o| reservations : accounts
    attempts ||--o{ workspaces : owns
    attempts ||--o{ tool_executions : invokes
    artifacts ||--o{ submissions : stores
    runs ||--o{ candidates : builds
    candidates ||--o{ inputs : orders
    submissions ||--o{ inputs : contributes
    candidates ||--o{ checks : receives
    requirements ||--o{ checks : defines
    artifacts ||--o{ checks : proves
    runs ||--o{ events : emits
    commands ||--o{ events : causes
    events ||--o{ outbox : schedules
```

**하나의 예시** — 실행 `R1`에서 파서 작업 `A`와 출력 작업 `B`가 병렬로 진행된다. `B`의 첫 번째 모델 턴은 429를 받고 다시 호출한다. 이때 `task_id`, `attempt_id`, `turn_id`는 유지하고 `call_id`와 `try_no`만 바꾼다. 통합 검사에서 결함이 발견되어 `B`를 수정하면 새 시도 `B2`를 배정한다. `A1 + B2`의 새 후보는 `A1 + B1`의 검사와 승인을 물려받지 않는다.

| 변경 범위 | 식별자 또는 순번 | 증가·교체하는 시점 |
|---|---|---|
| 실행 전체 | `run_id`, `revision` | 승인·취소·재배정·후보 교체 등 사용자 판단의 근거가 바뀔 때. 로그 조각마다 증가시키지 않는다. |
| 작업 권한 | `task_id`, `generation`, `attempt_id` | 재배정 전에 이전 권한을 회수한다. 새 배정은 더 큰 세대 번호를 쓴다. |
| 대화와 호출 | `session_id`, `turn_no`, `try_no` | 같은 대화의 다음 모델 턴과 같은 턴 내부 재전송을 구분한다. |
| 검증 | `candidate_id`, `check_id`, `generation`, `approval_round` | 검사별 최신 실행과 후보 전체의 사람 승인 유효 범위를 별개로 둔다. |
| 이벤트·로그 | `event_id`, `attempt_seq` | 전역 이벤트 순서와 시도별 상세 로그 순서를 분리한다. |
| 재시작 | `epoch_id` | 새 데몬이 OS 잠금을 얻을 때마다 발급한다. 이전 프로세스의 권한은 승계하지 않는다. |

## 2. 저장 규칙

- **쓰기 경계** — `metegd`가 상태 디렉터리의 OS 잠금을 잡고 전용 쓰기 스레드 한 개와 제한된 읽기 연결을 연다. 같은 저장소는 정규화한 Git 공통 디렉터리로 식별한다. 데이터베이스를 네트워크 공유 폴더에 두지 않는다.
- **타입** — 도메인 ID는 Rust가 발급하는 불투명한 `TEXT`다. `*_ms`는 UTC Unix 밀리초, `*_ns`는 같은 `epoch_id`에서만 비교할 단조 시각이다. 비용은 정수 `µUSD` 단위다. `1 USD = 1,000,000 µUSD`다. 64비트 정수는 웹 API에서 십진 문자열로 직렬화한다.
- **참조 무결성** — 전역 고유 ID 외에 `(run_id, …)` 복합 키를 둬 다른 실행의 시도·제출·증거가 섞이지 않게 한다. 선택 관계의 NULL은 명시한 상태에서만 허용한다. 삭제는 기본 `NO ACTION`을 유지하고 감사 증거에 연쇄 삭제를 사용하지 않는다. [SQLite 외래 키](https://www.sqlite.org/foreignkeys.html)
- **데이터 경계** — 정책·후보의 내용, 제출·입력 집합, 닫힌 검사 결과는 생성 후 변경하지 않는다. 이 규칙과 발급자 인증, 경로·JSON 형식, 상태 전이 검증은 Rust 저장소 계층이 보장한다. DB는 형식, 참조, 유일성, 제한된 상태 조합을 강제한다. 모델과 UI에는 SQL 실행 권한을 주지 않는다.
- **본문** — 원본 응답, 문맥, 로그, diff는 사용자 전용 디렉터리의 파일로 보관하고 DB에는 참조·해시·크기만 남긴다. `*_json`에는 작고 버전이 있는 계약과 마스킹한 메타데이터를 넣는다. 공급자 키, 인증 쿠키, 접속 코드는 저장하지 않는다.
- **연결 설정** — 연결마다 트랜잭션 전에 `foreign_keys=ON`을 확인한다. 초기 제안은 `busy_timeout=3000`, 쓰기 연결의 `synchronous=FULL`, 읽기 연결의 `query_only=ON`이다. 쓰기 트랜잭션을 잡고 네트워크·Git·파일 해시 계산을 기다리지 않는다. [SQLite 트랜잭션](https://www.sqlite.org/lang_transaction.html)
- **저널** — 배포 시 링크된 SQLite가 WAL 재설정 오류 수정을 포함하는지 확인한다. 3.51.3 이상 또는 수정이 확인된 백포트에서 WAL을 사용한다. 그 외에는 DELETE로 시작한다. [SQLite WAL 수정 내역](https://www.sqlite.org/wal.html#walresetbug)과 [STRICT 테이블](https://www.sqlite.org/stricttables.html)을 기준으로 한다.

## 3. 실행 가능한 스키마

`-- schema:`로 시작하는 SQL 블록을 순서대로 합치면 빈 DB에 적용할 수 있다. `-- example:` 블록은 런타임 쿼리 예시다. 순환 참조는 처음에 현재 시도·후보 포인터를 NULL로 두고 대상 행을 만든 뒤 같은 트랜잭션에서 연결한다.

### 3.1 프로젝트·정책·실행

`policies`는 프로젝트별 불변 버전이다. 각 `policy_id`에는 그 버전에서 요구하는 검사 목록까지 포함한다. 검사가 달라지면 정책 ID도 교체한다. `runs`의 예산과 정책은 사용자 확인을 거친 값만 허용한다.

```sql
-- schema: 01 roots
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TABLE daemon_epochs (
  epoch_id TEXT PRIMARY KEY, started_ms INTEGER NOT NULL, stopped_ms INTEGER
) STRICT;

CREATE TABLE projects (
  project_id TEXT PRIMARY KEY, name TEXT NOT NULL,
  git_common_dir TEXT NOT NULL UNIQUE, created_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE policies (
  policy_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects,
  version INTEGER NOT NULL CHECK(version > 0),
  policy_json TEXT NOT NULL, digest TEXT NOT NULL, created_ms INTEGER NOT NULL,
  UNIQUE(project_id, version), UNIQUE(project_id, policy_id)
) STRICT;

CREATE TABLE requirements (
  policy_id TEXT NOT NULL REFERENCES policies, check_id TEXT NOT NULL,
  issuer_kind TEXT NOT NULL CHECK(issuer_kind IN ('runner','reviewer','human')),
  spec_json TEXT NOT NULL,
  PRIMARY KEY(policy_id, check_id), UNIQUE(policy_id, check_id, issuer_kind)
) STRICT;

CREATE TABLE runs (
  run_id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects,
  policy_id TEXT NOT NULL, goal TEXT NOT NULL, base_ref TEXT NOT NULL, base_sha TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('planning','running','integrating','verifying',
    'blocked','cancelling','cancelled','failed','accepted')),
  revision INTEGER NOT NULL DEFAULT 0 CHECK(revision >= 0),
  budget_micro_usd INTEGER NOT NULL CHECK(budget_micro_usd >= 0),
  current_candidate_id TEXT, blocked_reason TEXT, deadline_ms INTEGER,
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
  UNIQUE(run_id, project_id),
  FOREIGN KEY(project_id, policy_id) REFERENCES policies(project_id, policy_id),
  FOREIGN KEY(run_id, current_candidate_id) REFERENCES candidates(run_id, candidate_id),
  CHECK(state NOT IN ('verifying','accepted') OR current_candidate_id IS NOT NULL)
) STRICT;
CREATE INDEX runs_dashboard ON runs(project_id, state, updated_ms DESC);
```

### 3.2 작업 그래프·시도·제출

`tasks.output_pos`가 있는 작업이 최종 후보에 반드시 들어간다. 같은 실행에서 위치는 유일하며 조립 순서를 고정한다. `dependencies`는 작업 사이의 관계, `attempt_inputs`는 배정 당시 읽은 **정확한 부모 제출**이다. `submissions`는 시도당 한 개이며 여러 파일은 하나의 매니페스트로 묶는다. `attempts.actor_id`에는 인증된 작성 주체를 기록한다.

```sql
-- schema: 02 tasks
CREATE TABLE tasks (
  task_id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs,
  role TEXT NOT NULL, contract_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('waiting','ready','running','submitted',
    'blocked','cancelled','failed')),
  priority INTEGER NOT NULL DEFAULT 0, ready_ms INTEGER, deadline_ms INTEGER,
  generation INTEGER NOT NULL DEFAULT 0 CHECK(generation >= 0),
  current_attempt_id TEXT, output_pos INTEGER CHECK(output_pos > 0),
  UNIQUE(run_id, task_id), UNIQUE(run_id, output_pos),
  FOREIGN KEY(run_id, task_id, generation, current_attempt_id)
    REFERENCES attempts(run_id, task_id, generation, attempt_id),
  CHECK(state NOT IN ('running','submitted') OR current_attempt_id IS NOT NULL)
) STRICT;
CREATE INDEX tasks_ready ON tasks(run_id, priority DESC, ready_ms, task_id)
  WHERE state = 'ready';

CREATE TABLE dependencies (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, parent_id TEXT NOT NULL,
  PRIMARY KEY(run_id, task_id, parent_id), CHECK(task_id <> parent_id),
  FOREIGN KEY(run_id, task_id) REFERENCES tasks(run_id, task_id),
  FOREIGN KEY(run_id, parent_id) REFERENCES tasks(run_id, task_id)
) STRICT;
CREATE INDEX dependencies_children ON dependencies(run_id, parent_id, task_id);

CREATE TABLE attempts (
  attempt_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, task_id TEXT NOT NULL,
  generation INTEGER NOT NULL CHECK(generation > 0),
  epoch_id TEXT NOT NULL REFERENCES daemon_epochs, actor_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('leased','executing','submitted','failed','cancelled','unknown')),
  lease_until_ms INTEGER NOT NULL, heartbeat_ms INTEGER NOT NULL,
  started_ms INTEGER NOT NULL, ended_ms INTEGER, outcome_json TEXT,
  UNIQUE(task_id, generation), UNIQUE(run_id, attempt_id),
  UNIQUE(run_id, task_id, attempt_id), UNIQUE(run_id, task_id, generation, attempt_id),
  FOREIGN KEY(run_id, task_id) REFERENCES tasks(run_id, task_id)
) STRICT;
CREATE UNIQUE INDEX attempts_live ON attempts(task_id) WHERE state IN ('leased','executing');
CREATE INDEX attempts_expiry ON attempts(lease_until_ms) WHERE state IN ('leased','executing');

CREATE TABLE artifacts (
  artifact_id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs,
  kind TEXT NOT NULL, relative_path TEXT NOT NULL CHECK(length(trim(relative_path)) > 0),
  digest TEXT NOT NULL CHECK(length(trim(digest)) > 0),
  bytes INTEGER NOT NULL CHECK(bytes >= 0), created_ms INTEGER NOT NULL,
  UNIQUE(run_id, artifact_id)
) STRICT;

CREATE TABLE submissions (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  artifact_id TEXT NOT NULL, base_sha TEXT NOT NULL, commit_sha TEXT, created_ms INTEGER NOT NULL,
  PRIMARY KEY(run_id, task_id, attempt_id),
  FOREIGN KEY(run_id, task_id, attempt_id) REFERENCES attempts(run_id, task_id, attempt_id),
  FOREIGN KEY(run_id, artifact_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;

CREATE TABLE attempt_inputs (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  parent_id TEXT NOT NULL, parent_attempt_id TEXT NOT NULL,
  PRIMARY KEY(run_id, attempt_id, parent_id), CHECK(task_id <> parent_id),
  FOREIGN KEY(run_id, task_id, attempt_id) REFERENCES attempts(run_id, task_id, attempt_id),
  FOREIGN KEY(run_id, parent_id, parent_attempt_id)
    REFERENCES submissions(run_id, task_id, attempt_id)
) STRICT;

CREATE TABLE rework_counts (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, defect_key TEXT NOT NULL,
  retries INTEGER NOT NULL CHECK(retries >= 0),
  PRIMARY KEY(run_id, task_id, defect_key),
  FOREIGN KEY(run_id, task_id) REFERENCES tasks(run_id, task_id)
) STRICT;
```

입력 계약은 목표, 읽을 자료, 허용 경로, 제출 형식과 종료 조건을 포함한다. 조정기가 그래프 저장 전 위상 정렬로 순환을 차단한다. DB의 `CHECK`는 자기 참조만 차단한다. 새 배정 시 현재 부모와 실제로 복사한 입력의 양방향 차집합이 비어 있어야 한다. 재작업은 `defect_key`별로 세고 검사 인프라 장애와 분리한다.

### 3.3 대화·모델 호출·예산

같은 세션에서 여러 턴을 대기시킬 수 있지만 진행 중인 턴은 하나다. `turns.active`는 재시도 대기까지 유지한다. `calls`는 전송을 시도할 때마다 새 행을 생성한다. `reserved`는 발송 전 예약, `in_flight`는 송신 의도가 커밋된 상태다. `sent_ns`가 없는 행으로 실제 송신을 주장하지 않는다.

```sql
-- schema: 03 inference
CREATE TABLE sessions (
  session_id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs,
  role TEXT NOT NULL, created_ms INTEGER NOT NULL, UNIQUE(run_id, session_id)
) STRICT;

CREATE TABLE turns (
  turn_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, session_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL, turn_no INTEGER NOT NULL CHECK(turn_no > 0),
  state TEXT NOT NULL CHECK(state IN ('waiting','active','done','failed','cancelled','unknown')),
  context_id TEXT NOT NULL, result_id TEXT, created_ms INTEGER NOT NULL,
  UNIQUE(session_id, turn_no), UNIQUE(run_id, turn_id),
  FOREIGN KEY(run_id, session_id) REFERENCES sessions(run_id, session_id),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  FOREIGN KEY(run_id, context_id) REFERENCES artifacts(run_id, artifact_id),
  FOREIGN KEY(run_id, result_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;
CREATE UNIQUE INDEX turns_one_active ON turns(session_id) WHERE state = 'active';

CREATE TABLE calls (
  call_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, turn_id TEXT NOT NULL,
  try_no INTEGER NOT NULL CHECK(try_no > 0), provider TEXT NOT NULL,
  account_key TEXT NOT NULL, model_group TEXT NOT NULL, model TEXT NOT NULL,
  provider_request_id TEXT, epoch_id TEXT REFERENCES daemon_epochs,
  state TEXT NOT NULL CHECK(state IN ('queued','reserved','in_flight','succeeded',
    'failed','cancelled','interrupted','unknown')),
  slot INTEGER CHECK(slot BETWEEN 1 AND 16),
  queued_ms INTEGER NOT NULL, not_before_ms INTEGER NOT NULL, intent_ms INTEGER,
  sent_ns INTEGER, headers_ns INTEGER, first_token_ns INTEGER, ended_ns INTEGER,
  ended_ms INTEGER, http_status INTEGER, reason TEXT,
  UNIQUE(turn_id, try_no),
  FOREIGN KEY(run_id, turn_id) REFERENCES turns(run_id, turn_id),
  CHECK((state IN ('reserved','in_flight')) = (slot IS NOT NULL)),
  CHECK(slot IS NULL OR epoch_id IS NOT NULL),
  CHECK(state <> 'in_flight' OR intent_ms IS NOT NULL),
  CHECK(ended_ns IS NULL OR sent_ns IS NULL OR ended_ns >= sent_ns)
) STRICT;
CREATE UNIQUE INDEX calls_global_slot ON calls(slot) WHERE slot IS NOT NULL;
CREATE UNIQUE INDEX calls_one_live ON calls(turn_id)
  WHERE state IN ('queued','reserved','in_flight');
CREATE INDEX calls_due ON calls(not_before_ms, queued_ms, run_id) WHERE state = 'queued';
CREATE INDEX calls_by_run ON calls(run_id, state);
CREATE INDEX calls_rate ON calls(provider, account_key, intent_ms, model_group);

CREATE TABLE reservations (
  call_id TEXT PRIMARY KEY REFERENCES calls, price_version TEXT NOT NULL,
  reserved_micro_usd INTEGER NOT NULL CHECK(reserved_micro_usd >= 0),
  estimate_in INTEGER NOT NULL CHECK(estimate_in >= 0),
  max_out INTEGER NOT NULL CHECK(max_out >= 0),
  state TEXT NOT NULL CHECK(state IN ('held','uncertain','settled','released')),
  actual_micro_usd INTEGER CHECK(actual_micro_usd >= 0),
  usage_json TEXT, created_ms INTEGER NOT NULL, resolved_ms INTEGER,
  CHECK((state = 'settled') = (actual_micro_usd IS NOT NULL)),
  CHECK((state IN ('settled','released')) = (resolved_ms IS NOT NULL))
) STRICT;

CREATE VIEW run_costs AS
SELECT c.run_id,
  SUM(CASE WHEN b.state IN ('held','uncertain') THEN b.reserved_micro_usd ELSE 0 END) AS held,
  SUM(CASE WHEN b.state = 'settled' THEN b.actual_micro_usd ELSE 0 END) AS spent
FROM calls c JOIN reservations b ON b.call_id = c.call_id GROUP BY c.run_id;

CREATE TRIGGER calls_start_queued BEFORE INSERT ON calls
WHEN NEW.state <> 'queued'
BEGIN
  SELECT RAISE(ABORT, 'call must start queued');
END;

CREATE TRIGGER calls_admit BEFORE UPDATE OF state ON calls
WHEN NEW.state IN ('reserved','in_flight') AND NEW.state <> OLD.state
BEGIN
  SELECT RAISE(ABORT, 'invalid transition or inactive owner') WHERE NOT EXISTS (
    SELECT 1 FROM turns t JOIN attempts a ON a.attempt_id = t.attempt_id
    JOIN tasks k ON k.current_attempt_id = a.attempt_id
    JOIN runs r ON r.run_id = t.run_id
    WHERE t.turn_id = NEW.turn_id AND t.state = 'active'
      AND a.epoch_id = NEW.epoch_id AND a.state = 'executing' AND k.state = 'running'
      AND r.state IN ('planning','running','integrating','verifying')
      AND ((OLD.state = 'queued' AND NEW.state = 'reserved')
        OR (OLD.state = 'reserved' AND NEW.state = 'in_flight' AND OLD.slot = NEW.slot
          AND EXISTS (SELECT 1 FROM reservations b WHERE b.call_id = NEW.call_id AND b.state = 'held')))
  );
END;

CREATE TRIGGER turns_drain BEFORE UPDATE OF state ON turns
WHEN NEW.state <> 'active' AND EXISTS (
  SELECT 1 FROM calls WHERE turn_id = OLD.turn_id AND slot IS NOT NULL
)
BEGIN
  SELECT RAISE(ABORT, 'close active transport before turn');
END;

CREATE TRIGGER reservations_closed BEFORE UPDATE ON reservations
WHEN OLD.state IN ('released','settled')
BEGIN
  SELECT RAISE(ABORT, 'reservation already closed');
END;

CREATE TABLE quota_scopes (
  provider TEXT NOT NULL, account_key TEXT NOT NULL, model_group TEXT NOT NULL,
  limits_json TEXT NOT NULL, cooldown_until_ms INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(provider, account_key, model_group)
) STRICT;
```

- **전체 한도** — 고정된 Tokio 허가 16개를 `ModelBroker`가 소유한다. DB의 [부분 고유 인덱스](https://www.sqlite.org/partialindex.html)는 1~16 슬롯의 중복 예약을 모든 실행에 걸쳐 막는다. 슬롯 번호를 계정·기동 세대별로 나누지 않는다. 운영 목표 16→8 축소는 기존 점유가 7개 이하일 때까지 신규 발송을 보류한다.
- **돈과 속도** — `run_costs`에서 예약과 확정 비용을 합산한다. 비용이 미확정인 요청은 예약을 남기되 HTTP 자리는 반환한다. `quota_scopes.model_group = '*'`는 계정 전체이고 구체적 그룹의 한도도 동시에 확인한다. 계정 키는 비밀값을 가리키는 별칭이다. 분당 요청·입출력 토큰은 공급자 규칙에 따라 최근 전송 의도와 사용량·미확정 예약으로 복원한다. 응답이 끝나도 분당 한도를 즉시 환급하지 않는다.
- **관측** — `epoch_id`별로 유효한 `[sent_ns, ended_ns)`, `[headers_ns, ended_ns)`, `[first_token_ns, ended_ns)`를 각각 겹쳐 센다. 종료 시각을 먼저 처리하고 불명확한 구간은 별도 집계한다. 예약 수, 정상 스트림 수, 공급자 내부 추론 수를 분리한다.

### 3.4 작업 공간·도구 실행·로그

쓰기 공간의 소유자와 외부 동작을 별도로 기록한다. 쓰기용 worktree는 저장소마다 2개, 통합은 1개만 유지한다. `quarantined`도 점유 중으로 센다. 읽기 전용 기준 사본은 여러 작업이 같은 파일을 참조할 수 있다.

```sql
-- schema: 04 execution
CREATE TABLE workspaces (
  workspace_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, project_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL, mode TEXT NOT NULL CHECK(mode IN ('read','write','integrate','check')),
  canonical_path TEXT NOT NULL, base_sha TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('preparing','active','quarantined','released')),
  writer_slot INTEGER CHECK(writer_slot IN (1,2)), scope_json TEXT NOT NULL,
  UNIQUE(run_id, attempt_id, workspace_id),
  FOREIGN KEY(run_id, project_id) REFERENCES runs(run_id, project_id),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  CHECK((mode = 'write') = (writer_slot IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX workspace_writer ON workspaces(project_id, writer_slot)
  WHERE mode = 'write' AND state <> 'released';
CREATE UNIQUE INDEX workspace_integrator ON workspaces(project_id)
  WHERE mode = 'integrate' AND state <> 'released';
CREATE UNIQUE INDEX workspace_path ON workspaces(canonical_path)
  WHERE mode <> 'read' AND state <> 'released';

CREATE TABLE tool_executions (
  tool_execution_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  workspace_id TEXT, occurrence INTEGER NOT NULL CHECK(occurrence > 0),
  tool_name TEXT NOT NULL, args_digest TEXT NOT NULL, intent_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('prepared','running','succeeded','failed','cancelled','unknown')),
  process_group TEXT, process_started_ms INTEGER, started_ms INTEGER, ended_ms INTEGER,
  exit_code INTEGER, result_id TEXT,
  UNIQUE(attempt_id, occurrence),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  FOREIGN KEY(run_id, attempt_id, workspace_id) REFERENCES workspaces(run_id, attempt_id, workspace_id),
  FOREIGN KEY(run_id, result_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;
CREATE INDEX tools_recover ON tool_executions(state, attempt_id)
  WHERE state IN ('prepared','running','unknown');

CREATE TABLE attempt_logs (
  run_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  attempt_seq INTEGER NOT NULL CHECK(attempt_seq > 0),
  artifact_id TEXT NOT NULL, created_ms INTEGER NOT NULL,
  PRIMARY KEY(attempt_id, attempt_seq),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  FOREIGN KEY(run_id, artifact_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;
```

경로 인덱스는 문자열의 일치만 확인한다. 조정기는 저장소별 임계 구역에서 상위·하위 경로, 심볼릭 링크, 보호 파일과 계약 충돌을 검사한다. 공유 읽기 사본은 쓰기 경로와 분리한다. 동일한 인자라도 서로 다른 `occurrence`는 별도 실행이다. 작업 소개 문구나 인자 해시를 중복 제거 키로 사용하지 않는다.

### 3.5 후보·필수 검사·사람 승인

`candidates`는 변경할 수 없는 결과를 가리킨다. `head_sha`는 코드 후보의 커밋이고 `report_id`는 읽기 전용 조사 결과다. `manifest_digest`에는 기준, 정렬한 입력·산출물 해시, 결과, 정책과 검증 환경을 포함한다. 변경 시 새 후보 ID를 만든다. 상태·승인 회차만 운영 중 변경한다.

```sql
-- schema: 05 verification
CREATE TABLE candidates (
  candidate_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, project_id TEXT NOT NULL,
  policy_id TEXT NOT NULL, base_sha TEXT NOT NULL, head_sha TEXT, report_id TEXT,
  manifest_digest TEXT NOT NULL, environment_digest TEXT NOT NULL,
  approval_round INTEGER NOT NULL DEFAULT 1 CHECK(approval_round > 0),
  state TEXT NOT NULL CHECK(state IN ('built','checking','accepted','rejected','superseded')),
  created_ms INTEGER NOT NULL,
  UNIQUE(run_id, candidate_id), UNIQUE(run_id, candidate_id, policy_id),
  FOREIGN KEY(run_id, project_id) REFERENCES runs(run_id, project_id),
  FOREIGN KEY(project_id, policy_id) REFERENCES policies(project_id, policy_id),
  FOREIGN KEY(run_id, report_id) REFERENCES artifacts(run_id, artifact_id),
  CHECK((head_sha IS NOT NULL) <> (report_id IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX candidate_accepted ON candidates(run_id) WHERE state = 'accepted';

CREATE TABLE inputs (
  run_id TEXT NOT NULL, candidate_id TEXT NOT NULL, task_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL, position INTEGER NOT NULL CHECK(position > 0),
  PRIMARY KEY(candidate_id, task_id), UNIQUE(candidate_id, position),
  FOREIGN KEY(run_id, candidate_id) REFERENCES candidates(run_id, candidate_id),
  FOREIGN KEY(run_id, task_id, attempt_id) REFERENCES submissions(run_id, task_id, attempt_id)
) STRICT;

CREATE TABLE checks (
  run_id TEXT NOT NULL, candidate_id TEXT NOT NULL, policy_id TEXT NOT NULL,
  check_id TEXT NOT NULL, generation INTEGER NOT NULL CHECK(generation > 0),
  approval_round INTEGER NOT NULL CHECK(approval_round > 0),
  issuer_kind TEXT NOT NULL, issuer_id TEXT NOT NULL CHECK(length(trim(issuer_id)) > 0),
  verdict TEXT NOT NULL CHECK(verdict IN ('pending','pass','fail','request_changes',
    'inconclusive','error','skipped','cancelled')),
  reason TEXT, evidence_id TEXT UNIQUE, started_ms INTEGER NOT NULL, closed_ms INTEGER,
  PRIMARY KEY(candidate_id, check_id, generation),
  FOREIGN KEY(run_id, candidate_id, policy_id) REFERENCES candidates(run_id, candidate_id, policy_id),
  FOREIGN KEY(policy_id, check_id, issuer_kind) REFERENCES requirements(policy_id, check_id, issuer_kind),
  FOREIGN KEY(run_id, evidence_id) REFERENCES artifacts(run_id, artifact_id),
  CHECK((verdict = 'pending') = (closed_ms IS NULL)),
  CHECK(verdict <> 'pass' OR evidence_id IS NOT NULL)
) STRICT;
CREATE INDEX checks_pending ON checks(run_id, issuer_kind) WHERE verdict = 'pending';
```

검사를 시작할 때 새 세대의 `pending` 행을 먼저 넣는다. 이전 세대의 늦은 성공으로 최신 실패가 덮이지 않는다. `issuer_id`는 창 ID나 모델이 스스로 적은 이름 대신 인증된 주체를 사용한다. 확정된 검사는 전용 `check_receipt` 산출물을 하나씩 갖는다. Rust는 발급 시점과 수락 직전에 후보 매니페스트·검사 ID·세대·발급자·회차·결과와 실제 파일 해시를 대조한다. 같은 증거 ID를 두 검사에 연결할 수 없다. 사람 승인도 정책이 요구하면 `issuer_kind='human'`인 검사로 저장한다. 이 경우 증거는 승인자·명령 ID·후보·회차·시각을 담은 기록이다.

**재검사 규칙** — 같은 후보에서 자동 검사나 리뷰를 재시작하면 한 트랜잭션에서 `approval_round`와 실행 버전을 올리고 해당 검사의 새 세대를 예약한다. 기존 사람 승인 대기는 취소하고 새 회차의 승인 행을 생성한다. 결과가 그대로 유효한 다른 자동 검사까지 반복할 필요는 없다. 검사 환경·정책·산출물이 바뀌면 후보 자체를 교체한다.

### 3.6 명령·이벤트·발송 대기

`commands`는 클라이언트에 반환할 최초 응답을 기억한다. `events`는 상태 변경을 UI에 다시 전달한다. `outbox`는 커밋 후 수행할 외부 작업을 추적한다. 이벤트를 다시 읽는 행위로 모델 호출을 시작하지 않는다.

```sql
-- schema: 06 delivery
CREATE TABLE commands (
  principal_id TEXT NOT NULL, command_id TEXT NOT NULL, run_id TEXT REFERENCES runs,
  kind TEXT NOT NULL, request_digest TEXT NOT NULL, expected_revision INTEGER,
  response_code INTEGER NOT NULL, response_json TEXT NOT NULL, created_ms INTEGER NOT NULL,
  PRIMARY KEY(principal_id, command_id), UNIQUE(run_id, principal_id, command_id)
) STRICT;

CREATE TABLE events (
  event_id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES runs,
  revision INTEGER NOT NULL, kind TEXT NOT NULL, payload_json TEXT NOT NULL,
  principal_id TEXT, command_id TEXT, source_id TEXT, source_event_id TEXT,
  created_ms INTEGER NOT NULL,
  FOREIGN KEY(run_id, principal_id, command_id) REFERENCES commands(run_id, principal_id, command_id),
  UNIQUE(source_id, source_event_id),
  CHECK((principal_id IS NULL) = (command_id IS NULL)),
  CHECK((source_id IS NULL) = (source_event_id IS NULL))
) STRICT;
CREATE INDEX events_by_run ON events(run_id, event_id);

CREATE TABLE outbox (
  dispatch_id TEXT PRIMARY KEY, event_id INTEGER NOT NULL REFERENCES events,
  kind TEXT NOT NULL, effect_key TEXT NOT NULL UNIQUE, payload_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('pending','claimed','done','cancelled','unknown')),
  owner_epoch TEXT REFERENCES daemon_epochs, lease_until_ms INTEGER,
  not_before_ms INTEGER NOT NULL, tries INTEGER NOT NULL DEFAULT 0 CHECK(tries >= 0),
  last_error TEXT,
  CHECK(state <> 'claimed' OR (owner_epoch IS NOT NULL AND lease_until_ms IS NOT NULL))
) STRICT;
CREATE INDEX outbox_due ON outbox(not_before_ms, dispatch_id) WHERE state = 'pending';
CREATE INDEX outbox_event ON outbox(event_id);
```

`event_id`는 보존 기간이 지난 이벤트를 지운 뒤에도 이미 커밋한 번호를 재사용하지 않도록 [AUTOINCREMENT](https://www.sqlite.org/autoinc.html)를 사용한다. 중간에 빈 번호가 있어도 정상이다. 외부 보고는 `source_id + source_event_id`를 하나의 수신 사건에 부여한다. 같은 보고에서 파생되는 추가 이벤트는 별도 식별자를 사용한다.

### 3.7 현재 수락 가능한 후보 조회

`eligible_candidates`는 **필수 입력의 누락과 추가, 순서 불일치, 오래된 시도, 자동 검사나 독립 리뷰가 없는 정책, 증거 누락, 작성자 자신의 검토, 이전 사람 승인**을 제외한다. `checks`의 발급 역할은 `requirements`와의 복합 외래 키에서 검사한다. 재귀 조회는 최종 제출에 참여한 부모를 따라가며 배정 당시 읽은 제출과 현재 부모의 대응을 확인한다. 최종 수락에는 이 조회와 별도로 Git 및 파일의 실물 확인이 필요하다.

```sql
-- schema: 07 eligibility
CREATE VIEW eligible_candidates AS
SELECT r.run_id, r.revision, c.candidate_id, c.policy_id, c.base_sha,
       c.head_sha, c.report_id, c.manifest_digest, c.approval_round
FROM runs r JOIN candidates c
  ON c.run_id = r.run_id AND c.candidate_id = r.current_candidate_id
 AND c.policy_id = r.policy_id AND c.base_sha = r.base_sha
WHERE r.state = 'verifying' AND c.state = 'checking'
  AND EXISTS (SELECT 1 FROM tasks t WHERE t.run_id = r.run_id AND t.output_pos IS NOT NULL)
  AND NOT EXISTS (
    SELECT 1 FROM tasks t
    WHERE t.run_id = r.run_id AND t.output_pos IS NOT NULL AND (
      t.state <> 'submitted' OR NOT EXISTS (
        SELECT 1 FROM inputs i
        JOIN attempts a ON a.attempt_id = i.attempt_id
        JOIN submissions s ON s.run_id = i.run_id AND s.task_id = i.task_id AND s.attempt_id = i.attempt_id
        WHERE i.candidate_id = c.candidate_id AND i.task_id = t.task_id
          AND i.position = t.output_pos AND i.attempt_id = t.current_attempt_id
          AND a.state = 'submitted' AND s.base_sha = c.base_sha
      )
    )
  )
  AND NOT EXISTS (
    SELECT 1 FROM inputs i JOIN tasks t ON t.task_id = i.task_id
    WHERE i.candidate_id = c.candidate_id AND t.output_pos IS NULL
  )
  AND NOT EXISTS (
    WITH RECURSIVE lineage(task_id, attempt_id) AS (
      SELECT task_id, attempt_id FROM inputs WHERE candidate_id = c.candidate_id
      UNION
      SELECT x.parent_id, x.parent_attempt_id FROM lineage l
      JOIN attempt_inputs x ON x.attempt_id = l.attempt_id
    )
    SELECT 1 FROM lineage l JOIN tasks t ON t.task_id = l.task_id
    JOIN attempts a ON a.attempt_id = l.attempt_id
    WHERE t.state <> 'submitted' OR a.state <> 'submitted'
       OR t.current_attempt_id IS NOT l.attempt_id
       OR EXISTS (
         SELECT parent_id FROM dependencies WHERE run_id = c.run_id AND task_id = l.task_id
         EXCEPT SELECT parent_id FROM attempt_inputs WHERE run_id = c.run_id AND attempt_id = l.attempt_id
       )
       OR EXISTS (
         SELECT parent_id FROM attempt_inputs WHERE run_id = c.run_id AND attempt_id = l.attempt_id
         EXCEPT SELECT parent_id FROM dependencies WHERE run_id = c.run_id AND task_id = l.task_id
       )
  )
  AND EXISTS (SELECT 1 FROM requirements q WHERE q.policy_id = c.policy_id AND q.issuer_kind <> 'human')
  AND NOT EXISTS (
    SELECT 1 FROM requirements q WHERE q.policy_id = c.policy_id AND NOT EXISTS (
      SELECT 1 FROM checks k
      WHERE k.candidate_id = c.candidate_id AND k.check_id = q.check_id
        AND k.generation = (SELECT MAX(n.generation) FROM checks n
                            WHERE n.candidate_id = k.candidate_id AND n.check_id = k.check_id)
        AND k.verdict = 'pass' AND EXISTS (
          SELECT 1 FROM artifacts e WHERE e.artifact_id = k.evidence_id AND e.kind = 'check_receipt'
        )
        AND (k.issuer_kind <> 'human' OR k.approval_round = c.approval_round)
        AND NOT EXISTS (
          SELECT 1 FROM inputs i JOIN attempts a ON a.attempt_id = i.attempt_id
          WHERE i.candidate_id = c.candidate_id AND a.actor_id = k.issuer_id
        )
    )
  );
PRAGMA user_version = 1;
COMMIT;
```

## 4. 쓰기 절차와 경합 처리

이 절의 예시 쿼리는 `BEGIN IMMEDIATE`로 시작한 Rust 트랜잭션에서 실행한다. 각 조건부 쓰기는 영향받은 행 수가 정확히 1이어야 한다. 아니면 전체를 롤백하고 중복 명령인지, 버전·기한·예산 충돌인지 구분한다. 아래 쿼리 밖의 공통 단계인 명령 응답, 이벤트와 필요한 발송 의도 기록까지 성공해야 커밋한다.

### 4.1 명령, 선점, 재배정

1. 인증된 `principal_id`와 `command_id`로 명령을 조회한다. 같은 대상·명령·예상 버전·정규화한 본문의 해시가 일치하면 최초 응답을 재사용한다. 같은 키로 다른 입력을 보내면 `409`다. 권한을 재확인한 후에만 과거 응답을 노출한다.
2. 작업을 선점할 때 실행 상태, 기한, 모든 부모의 현재 제출, 경로 점유를 확인한다. 새 `attempts` 행과 `attempt_inputs` 스냅샷을 만든다. 아래 갱신 후 예약 결과와 이벤트를 같이 커밋한다. 장시간 준비 작업 뒤에도 소유권을 재확인한다.
3. 제출은 `run_id + task_id + current_attempt_id + generation + epoch_id` 및 유효한 임대가 일치할 때만 받는다. 배정 당시 입력 집합을 다시 대조하고 외부 쓰기가 끝났는지 확인한다. 늦은 결과는 이전 시도 이력과 비용에만 반영한다.
4. 부모 교체 시 `dependencies`를 재귀 탐색한다. 영향받는 자손의 현재 포인터와 제출 권한을 해제하고 대기 상태로 돌린다. 기존 후보를 `superseded`로 바꾸고 현재 후보 포인터를 비운다. 이 변경과 취소 의도를 함께 커밋한다. 이전 작업 공간은 종료 확인 전까지 유지한다.

```sql
-- example: claim
UPDATE tasks
SET state = 'running', generation = generation + 1, current_attempt_id = :new_attempt
WHERE run_id = :run AND task_id = :task AND state = 'ready'
  AND generation = :expected_generation AND current_attempt_id IS NULL
  AND (deadline_ms IS NULL OR deadline_ms > :now)
  AND EXISTS (SELECT 1 FROM runs r WHERE r.run_id = :run
              AND r.state IN ('planning','running','integrating','verifying')
              AND (r.deadline_ms IS NULL OR r.deadline_ms > :now));
```

### 4.2 16개 슬롯과 비용 예약

Rust가 공용 실행 허가와 계정·모델별 여유를 동시에 확인한다. 전역 슬롯 번호 하나를 고르고 아래 두 문장을 같은 트랜잭션에서 실행한다. `run_costs`에 첫 예약 전에는 행이 없으므로 `LEFT JOIN`과 `COALESCE`가 필요하다. 지출 한도에 맞지 않으면 첫 갱신까지 롤백하고 Rust 허가도 반환한다.

```sql
-- example: reserve
UPDATE calls SET state = 'reserved', slot = :slot, epoch_id = :epoch
WHERE call_id = :call AND state = 'queued' AND not_before_ms <= :now
  AND EXISTS (
    SELECT 1 FROM turns t JOIN attempts a ON a.attempt_id = t.attempt_id
    JOIN tasks k ON k.task_id = a.task_id JOIN runs r ON r.run_id = t.run_id
    WHERE t.turn_id = calls.turn_id AND a.lease_until_ms > :now
      AND (k.deadline_ms IS NULL OR k.deadline_ms > :now)
      AND (r.deadline_ms IS NULL OR r.deadline_ms > :now)
  );

INSERT INTO reservations(call_id, price_version, reserved_micro_usd,
                         estimate_in, max_out, state, created_ms)
SELECT c.call_id, :price_version, :estimate, :input, :output, 'held', :now
FROM calls c JOIN runs r ON r.run_id = c.run_id
LEFT JOIN run_costs b ON b.run_id = r.run_id
WHERE c.call_id = :call AND c.state = 'reserved' AND c.epoch_id = :epoch
  AND :estimate <= r.budget_micro_usd - COALESCE(b.spent, 0) - COALESCE(b.held, 0);
```

발송 전에는 취소·임대·기한과 계정 한도를 다시 확인한다. `reserved → in_flight`로 바꾸며 `intent_ms`와 발송 의도 상태를 먼저 커밋한다. 그 뒤에만 HTTP를 한 번 전송한다. 실제 송신·수신 시각은 별도로 기록한다. 첫 헤더가 도착해도 허가를 유지한다.

| 종료 상황 | 호출과 예약 처리 |
|---|---|
| 미송신 확정 | 대기 호출은 `cancelled`로, 이미 잡은 예약은 `released`로 바꾼다. |
| 정상 종료·사용량 확정 | 응답 본문을 정리한 뒤 슬롯을 NULL로 만들고 `settled`에 실제 금액을 한 번 기록한다. |
| 송신 가능성 있음·사용량 미확정 | 전송을 정리하고 호출에 `interrupted` 또는 `unknown`, 예약에 `uncertain`을 남긴다. 확인 전 자동 재송신하지 않는다. |
| 확정된 일시 오류 | 슬롯을 반환하고 계정의 재개 시각을 기록한다. 같은 턴에 새 `try_no`와 `call_id`를 만든다. 비용은 발송 건별로 정산한다. |

```sql
-- example: settle
UPDATE reservations
SET state = 'settled', actual_micro_usd = :actual, usage_json = :usage, resolved_ms = :now
WHERE call_id = :call AND state IN ('held','uncertain');
```

이미 정산한 사용량 보고가 다시 오면 저장값과 대조하고 차이가 있으면 운영 확인 대상으로 남긴다. 확정액이 추정치를 초과해도 실제 금액을 보존하고 새 예약을 멈춘다. 통화·토큰 산술은 Rust에서 정수 범위를 검사한다.

### 4.3 증거 등록과 수락

검사 응답은 `pending` 행에만 한 번 반영한다. 작업자 자신의 검토, 다른 세대의 결과, 현재 후보와 무관한 결과를 거절한다. 재검사 때 기존 대기를 취소하고 해당 검사와 사람 승인에 더 큰 세대 번호를 부여한다.

```sql
-- example: attest
UPDATE checks
SET verdict = :verdict, evidence_id = :evidence, closed_ms = :now
WHERE candidate_id = :candidate AND check_id = :check_id AND generation = :generation
  AND issuer_id = :authenticated_actor AND verdict = 'pending'
  AND generation = (SELECT MAX(k.generation) FROM checks k
                    WHERE k.candidate_id = :candidate AND k.check_id = :check_id)
  AND NOT EXISTS (SELECT 1 FROM inputs i JOIN attempts a ON a.attempt_id = i.attempt_id
                 WHERE i.candidate_id = :candidate AND a.actor_id = :authenticated_actor)
  AND EXISTS (
    SELECT 1 FROM runs r JOIN candidates c ON c.candidate_id = r.current_candidate_id
    WHERE r.run_id = checks.run_id AND c.candidate_id = :candidate
      AND r.state = 'verifying' AND c.state = 'checking'
      AND (checks.issuer_kind <> 'human' OR checks.approval_round = c.approval_round)
  );
```

수락 직전에 보호된 검사 환경, 증거 파일과 Git 기준·결과 SHA를 다시 확인한다. 보고서 후보는 커밋 대신 보고서의 ID와 해시를 대조한다. 아래 두 문장과 수락 이벤트를 한 트랜잭션으로 묶는다. 실행을 먼저 갱신해야 `eligible_candidates`가 검사 중인 후보를 볼 수 있다.

```sql
-- example: accept
UPDATE runs SET state = 'accepted', revision = revision + 1, updated_ms = :now
WHERE run_id = :run AND revision = :expected_revision AND EXISTS (
  SELECT 1 FROM eligible_candidates e
  WHERE e.run_id = :run AND e.candidate_id = :candidate
    AND e.base_sha = :base AND e.policy_id = :policy
    AND e.head_sha IS :head AND e.report_id IS :report
    AND e.manifest_digest = :manifest AND e.approval_round = :round
);

UPDATE candidates SET state = 'accepted'
WHERE run_id = :run AND candidate_id = :candidate AND state = 'checking';
```

사람 승인만 끝나고 다른 필수 검사가 남아 있다면 승인 기록과 `revision` 변경을 커밋하고 `verifying`을 유지한다. 마지막 조건이 충족될 때만 수락 절차를 실행한다. Git과 DB 사이에는 공통 커밋이 없으므로 수락은 기록된 후보에 한정한다. 추후 브랜치에 적용할 때 기준을 다시 확인한다.

## 5. 재시작과 운영

### 5.1 커밋 이후의 작업과 장애 복구

데몬은 OS 잠금을 확보하고 `daemon_epochs`에 새 행을 저장한다. 아래 상태를 대조한 후 새 배정을 시작한다. 이전 기동에서 보유한 슬롯이 남았다고 새 슬롯 집합을 만들지 않는다.

| 중단 지점 | 재기동 시 조치 |
|---|---|
| 그래프·명령 커밋 전 | 미완료 트랜잭션은 반영되지 않는다. 같은 명령 ID를 다시 받을 수 있다. |
| 커밋 후 응답 전달 전 | `commands`의 최초 응답을 재사용하고 `events`에서 변경을 재생한다. |
| `queued` 또는 `reserved` 후 발송 의도 기록 전 | 발송이 없음을 확인하면 이전 예약을 해제하고 재배정한다. 이미 종료한 `call_id`는 다시 사용하지 않는다. |
| `in_flight` 저장 후 완료 확정 전 | 이전 로컬 전송의 종료를 확인하고 슬롯을 비운다. `unknown`과 `uncertain`을 남기며 제공자 요청 ID와 사용량을 먼저 대조한다. |
| 도구 실행·파일 쓰기 후 결과 기록 전 | 프로세스 그룹과 시작 시각, 실제 파일 해시와 Git ref를 읽는다. 미확정 쓰기 공간은 `quarantined`로 둔다. |
| `outbox.claimed` 후 처리 확인 전 | 외부 효과별 `effect_key`로 결과를 대조한다. 미실행이 확실하거나 멱등인 경우에만 재발송한다. |
| 임대 만료·취소·이전 기동의 늦은 응답 | 제출 권한을 회수한다. 이전 시도 이력과 실제 비용은 기록하고 현재 작업이나 후속 도구 실행에는 적용하지 않는다. |

`outbox`는 실행 의도의 유실을 막는다. 외부 서비스가 실제로 한 번만 수행한다는 보장은 별도로 확인해야 한다. 디스크 부족, DB 잠금 시간 초과, 마이그레이션 오류가 발생하면 확인되지 않은 새 외부 작업은 시작하지 않는다.

### 5.2 화면 복구와 조회 경로

1. `GET /snapshot`은 하나의 읽기 트랜잭션에서 상태와 `COALESCE(MAX(event_id),0)`을 읽는다. 커밋 후 화면당 한 SSE 연결로 해당 커서 이후를 읽는다.
2. 이벤트 목록은 `WHERE event_id > :cursor ORDER BY event_id LIMIT :batch`로 읽는다. 알림은 조회를 깨우는 신호로만 사용한다. 특정 실행의 상세 이력은 `events_by_run`을 이용한다.
3. 상세 로그는 `WHERE attempt_id = :id AND attempt_seq > :seq ORDER BY attempt_seq`로 읽는다. 큰 로그는 묶어서 저장하고 개별 토큰마다 실행 버전을 변경하지 않는다.
4. 이벤트 정리는 연속된 앞부분만 제거하며 마지막 전역 이벤트와 미완료 발송이 참조한 행을 보존한다. 커서가 보존 범위보다 오래됐거나 복원한 DB의 최대 번호보다 크면 `reset_required`를 반환한다. 백업 복원 후에는 기존 클라이언트 세션을 만료시키고 스냅샷부터 시작한다.

| 자주 사용하는 조회 | 인덱스 또는 키 | 튜닝 기준 |
|---|---|---|
| 실행별 준비 작업·후속 작업 | `tasks_ready`, `dependencies_children` | 실제 실행 계획에서 전체 작업 이력 스캔 여부 확인 |
| 임대 회수·도구 복구 | `attempts_expiry`, `tools_recover` | 종료된 이력과 현재 점유를 구별 |
| 호출 배정·속도 제한 | `calls_due`, `calls_rate`, `calls_global_slot` | 발송 가능 시각과 계정별 최근 사용량의 조회 시간 |
| 실행 비용·승인 대기 | `calls_by_run`, `checks_pending` | 긴 실행에서 예약 집계 시간이 늘면 검증 가능한 실행별 요약 추가 |
| 수락 검증 | `inputs`, `attempt_inputs`, `checks`의 기본 키 | 구체적인 실행과 후보에 한정한다. 대시보드 목록에서 전체 재귀 판정을 반복하지 않는다. |

### 5.3 마이그레이션·백업·보존

- 문서 버전은 `v0.0.1`, 최초 물리 스키마는 `PRAGMA user_version = 1`이다. 배포 시 DDL을 `crates/store/migrations/0001_initial.sql`로 옮긴다. 기존 실험의 `producers`는 `tasks + attempts + submissions`에서 얻는다. 실험용 DB에 이 DDL을 덧붙이지 않는다.
- 시작 시 버전을 비교하고 새 버전이 필요한 경우 배정을 중지한다. [SQLite Online Backup API](https://www.sqlite.org/backup.html)로 일관된 DB 사본을 만들고 참조된 불변 파일과 로컬 Git ref도 보존한다. 활성 DB 파일 하나만 복사하는 방식은 사용하지 않는다.
- 이후 변경은 순차 마이그레이션으로 적용한다. 각 단계에서 외래 키 검사와 무결성 검사를 수행하고 성공해야 버전을 올린다. 더 높은 버전의 DB에는 쓰지 않는다. 복원 시 DB·파일·Git 기준점을 함께 맞추고 외부 효과와 과금 내역을 다시 확인한다.
- 작업 지침, 프롬프트, 로그와 증거는 보존 정책을 구분한다. `v0.0.1`에서는 명시적인 보존 정책을 정하기 전 자동 삭제를 끈다. 미확정 비용, 활성 임대, 발송 대기, 수락 근거, 재전송 가능한 명령을 먼저 확인한다. 파일 정리는 DB와 참조 관계를 대조한 후 수행한다.

## 6. 검증과 적용 순서

### 설계 검증 결과

2026-12-27에 SQLite 3.45.1의 메모리 DB와 DELETE 저널을 사용하는 임시 파일 DB에서 확인했다. 이 문서의 7개 스키마 블록과 5개 예시 쿼리를 추출해 실행했다. 경합 시험은 별도 임시 테스트 코드로 수행했으며 아래 표는 그 조건과 관측값이다.

| 시험 | 관측값 |
|---|---|
| 빈 DB에 최초 적용 | 사용자 테이블 26개, 명시적 인덱스 20개, 뷰 2개, 트리거 4개. `integrity_check` 정상, `foreign_key_check` 위반 0건 |
| 두 실행에서 8개씩 예약·발송 상태 전이 | 사용 중인 슬롯 재사용과 17번 슬롯을 거절했다. 기존 1건 취소 후 대기 호출이 진입했다. |
| 예산 300 µUSD, 건당 100 µUSD, 독립 연결 16개 | 10회 모두 3건만 예약했다. 나머지 13건은 슬롯까지 롤백했다. |
| 취소 후 미정산·중복 정산 | 예약액을 유지하고 실제 금액 확정 후 같은 보고를 다시 반영하지 않았다. |
| 이전 입력·자체 리뷰·잘못된 증거 | 부모 제출 변경, 의존성 누락, 입력 순서 변경, 작성자 검토, 다른 종류의 증거에서 수락을 거절했다. |
| 재검사 후 통과 | 기존 실험에 사람 승인을 추가하면 재검사 통과 뒤 옛 승인이 다시 유효해졌다. 새 설계에서는 새 회차의 승인 전까지 수락되지 않았다. |
| 같은 후보와 버전으로 독립 연결 2개가 수락 | 10회 모두 한 번만 수락하고 실행 버전이 7에서 8로 바뀌었다. |

위 시험은 로컬 SQL의 제약과 트랜잭션 동작을 검증한다. 실제 HTTP 스트림은 [별도 Rust 실험](../../experiments/parallel-calls/ADMISSION.md)에서 다룬다. Rust 데몬의 강제 종료, 파일 증거의 진위 확인, 실제 공급자 사용량 조회와 WAL 환경의 부하 시험은 제품 통합 단계에 남아 있다.

### 빈 DB에 적용하는 방법

저장소 루트에서 아래 명령을 실행한다. `:memory:`만 사용하고 실제 사용자 DB나 프로젝트 파일을 변경하지 않는다. 이 명령은 DDL 적용과 DB 무결성을 검사한다. 위 경합 시험의 데이터는 포함하지 않는다.

```sh
doc=docs/design/2026-12-27-database-schema-design-v0.0.1.md
{
  awk '/^-- schema: / { emit=1 } /^```$/ { emit=0 } emit' "$doc"
  printf '%s\n' 'PRAGMA user_version;' 'PRAGMA foreign_key_check;' 'PRAGMA integrity_check;'
} | sqlite3 -bail :memory:
```

예상 출력은 스키마 버전 `1`과 `ok`다. 외래 키 위반이 있으면 그 사이에 해당 행이 출력된다.

### 구현 인수 기준

1. **M1** — 전체 최초 마이그레이션을 설치한다. 커밋 경계마다 강제 종료하고 명령 재전송, 그래프 원자성, 한 번만 선점되는지 확인한다.
2. **M2~M4** — 실제 `ModelBroker`에서 16+1, 목표값 축소, 대기 취소, 429, 금액 미확정과 재기동을 시험한다. 두 클라이언트가 같은 커서에서 뒤처져도 실행이 중복되지 않아야 한다.
3. **M5~M6** — [기존 판정 25개](../../experiments/acceptance/cases.sql)를 새 관계에 맞게 이식한다. 부모 교체 중 자손 실행, 재검사 중 승인, 검사 환경 변경과 후보 조립 순서 변경을 추가한다.
4. **M7** — WAL 지원 빌드와 DELETE 환경 모두에서 실제 로그 부하·복원·디스크 부족·버전 불일치를 재현한다. 원격 호출과 외부 쓰기의 불확실성이 해소되기 전에는 자동 실행을 재개하지 않는다.
