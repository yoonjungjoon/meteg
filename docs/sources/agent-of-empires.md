# Agent of Empires에서 배우는 세션 실행과 복구

분석 대상은 [Agent of Empires v1.31.0](https://github.com/agent-of-empires/agent-of-empires/releases/tag/v1.31.0)의 [커밋 `62dcab2be4792f95fb0962d923c3cb81abe115ae`](https://github.com/agent-of-empires/agent-of-empires/tree/62dcab2be4792f95fb0962d923c3cb81abe115ae)이다.
아래는 해당 태그의 Rust 서버와 테스트를 읽은 정적 분석이다. 테스트 실행, 16개 실세션 부하 측정, 특정 개발자의 사용 방식 확인은 포함하지 않았다.

**Meteg에 가장 유용한 부분은 화면이 닫힌 뒤에도 데몬이 실행 상태를 책임지는 구조다.**
16개 세션을 화면에 유지하면서 일부만 실행하고, 브라우저와 데스크톱 양쪽에서 같은 작업을 제어할 때 필요한 경계를 보여준다.
세션은 사용자가 보는 작업 공간이고, 워커는 실행 프로세스이며, 턴은 한 번의 프롬프트 처리 단위다. 세 수치는 독립적으로 관찰해야 한다.

## 1. 요청은 어디서 한 번만 처리되는가

[Axum 라우터](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/router.rs#L20-L45)는 전체 상태 조회와 구독을 `/api/runtime/snapshot`, `/api/runtime/ws`로 분리한다.
세션 생성은 `POST /api/sessions`에서 시작하며, [세션별 API](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/router.rs#L747-L815)는 tmux 화면과 ACP(Agent Client Protocol) 이벤트에 서로 다른 소켓을 제공한다.

1. [생성 핸들러](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/sessions/create.rs#L1641-L1688)는 선택적으로 받은 `idempotency_key`별로 잠금을 잡고 기존 세션을 찾는다. 생성이 확정됐다면 기존 세션을 200으로 돌려준다.
2. 미완료 세션에 최근 실패 기록이 있으면 그 실패를 반환한다. 결과가 불분명하거나 이전 부팅 때 보낸 요청을 확인할 수 없으면 `CreateOutcomeUnknown`으로 재실행을 막는다.
3. [생성 태스크](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/sessions/create.rs#L2486-L2529)가 잠금과 진행 상태를 넘겨받아 세션 서비스에 생성을 맡긴다. HTTP 연결이 끊겨도 태스크가 후처리를 마친다.
4. 핸들러는 생성 성공 시 201을 보낸다. `wait_ready`가 켜져도 `Starting`을 벗어날 때까지만 제한 시간 안에서 기다린다. 작업 성공 여부는 이후 이벤트로 판단해야 한다.

**Meteg 제안** — 첫 전송 전에 클라이언트가 요청 ID를 만들고 재전송 때 재사용한다. Rust 데몬은 요청 ID, 본문 해시, 생성한 실행 ID, 처리 결과를 저장한다.
같은 키에 다른 본문이 오면 충돌로 거절한다. 다른 기기에서 독립적으로 만든 요청의 중복은 작업별 실행 권한을 원자적으로 획득하는 단계에서 막는다.

## 2. 후속 메시지와 작업 배정은 어떻게 구분하는가

[큐 API](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/router.rs#L862-L874)는 세션별 등록·조회·비우기와 메시지별 편집·삭제를 제공한다.
[등록 처리](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/queue.rs#L75-L144)는 세션의 제출 잠금을 얻고 프롬프트 ID로 재시도를 조회한다.
이미 처리된 메시지에는 `delivered`, `cleared`, `delivery_unknown` 중 해당 결과를 반환한다. [첨부 파일](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/queue.rs#L1-L8)은 이벤트 보존 정리와 분리해 저장하며 세션별 용량 상한이 있다.

[서버의 주기적 처리](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/acp_reconciler/mod.rs#L771-L808)는 열린 탭이 없어도 실행 가능한 세션을 찾아 후속 입력을 보낸다. 휴면 상태라면 먼저 깨워 재개 절차를 거치게 한다.
[세션 서비스](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/session_service.rs#L3702-L3788)는 같은 세션에서 두 번 동시에 큐를 소비하지 않도록 하고, 이전 전송 결과가 불확실하면 멈춘다.
메시지를 순번대로 정렬한 뒤 일반 메시지 여러 건을 한 턴으로 합칠 수 있다. 대화 초기화나 압축 명령은 묶음의 경계가 된다.
워커가 다시 준비되길 기다리는 동안에는 재개 작업도 필요로 하는 세션 잠금을 잡지 않는다. 이 순서가 뒤집히면 재개와 큐 처리 양쪽이 기다리게 된다.

**Meteg 제안** — 같은 대화의 후속 지시만 묶을 수 있게 한다. 독립적인 구현·리뷰·테스트는 각각 작업 ID와 완료 조건을 가지며 의존성이 충족된 순서로 배정한다.
예를 들어 구현 두 건이 같은 API를 고친다면 두 결과를 합친 커밋에서 통합 테스트를 따로 실행한다. 메시지 전송 기록으로 완료 조건을 채우지 않는다.

## 3. 워크트리와 프로세스는 누가 소유하는가

| 단계 | 원문에서 확인한 동작 | Meteg 적용 |
|---|---|---|
| Git 준비 | [경로 검사와 브랜치 생성](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/git/worktree/create.rs#L346-L407)에서 이미 존재하는 경로를 검사하고, 만든 브랜치와 체크아웃 성공 여부 및 불확실성을 따로 기록한다. | 기준 커밋과 실행별 경로를 기록하고, 충돌 시 다른 사용자의 디렉터리를 덮어쓰지 않는다. |
| 공유 저장소 변경 | [저장소별 잠금](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/git/worktree/create.rs#L81-L91)은 같은 프로세스에서 Git 설정을 쓰는 작업을 직렬화한다. fetch와 clone은 잠금 밖에 둔다. | Git 공통 디렉터리를 식별해 같은 저장소의 변경을 조율한다. 외부 Git 프로세스와 발생한 잠금 오류도 처리한다. |
| 실행 준비 | [실행 전 훅](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/session_spawn.rs#L902-L941)이 실패하면 되돌린다. 성공하면 잠금을 다시 잡고 생성 세대 번호와 실행 소유권을 재확인한다. | 느린 준비 작업 도중 취소되거나 대체된 실행이 뒤늦게 시작되지 않게 한다. |
| 프로세스 시작 | [샌드박스 확인과 실행](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/session_spawn.rs#L1155-L1236)에서 작업 디렉터리, 모델, 샌드박스 정보와 예약을 감독자에게 전달한다. 성공이 확정되면 보류한 첫 지시를 보낸다. tmux 첫 입력은 별도 경로다. | 워크트리는 파일 변경을 분리한다. 실행 권한, 네트워크, 환경 변수, 포트와 DB는 별도로 통제한다. |
| 실패 정리 | [생성 롤백](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/session_spawn.rs#L689-L723)은 직접 생성한 체크아웃과 소유 브랜치 등을 구별해 정리 요청을 구성하고 세대 번호로 정리 권한을 확인한다. | 소유 여부가 불분명하거나 미커밋 변경이 있으면 경로를 보존하고 복구 대상으로 표시한다. |

## 4. 16개를 띄우면 무엇이 제한되는가

[전역 설정](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/session/config/mod.rs#L537-L550) `acp.max_concurrent_workers`는 구조화된 세션의 ACP 워커 프로세스 수를 제한한다.
이 버전의 [기본값은 100](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/session/config/mod.rs#L877-L879)이다. 이 숫자로 tmux 세션 수, 모델 API의 동시 호출 수, 머신이 감당할 수 있는 빌드 수를 추론할 수 없다.

- [워커 예약](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/supervisor/launch.rs#L186-L237) 시 감독자는 먼저 실행 권한을 예약한다. 새 프로세스를 띄울 때 상한을 초과하면 방금 잡은 예약을 반납한다.
- [점유량 계산](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/runner_lifecycle.rs#L1881-L1909)은 시작 중인 프로세스와 정리 중인 항목도 센다. 데몬에서 분리된 살아 있는 러너를 레지스트리로 보완하며, 기존 러너에 다시 붙는 동안에는 같은 러너를 두 번 세지 않는다.
- [자동 재개 루프](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/acp_reconciler/mod.rs#L567-L582)는 별도 세마포어를 둔다. 한 번의 재개 묶음에서 동시 처리 수는 워커 상한과 [상수 4](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/acp_reconciler/mod.rs#L40-L46) 중 작은 값이다. 상한 16에서도 재개 시도는 최대 4개씩 진행된다.
- 용량 부족 시 [백그라운드 재개](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/acp_reconciler/mod.rs#L603-L624)는 재시도 횟수를 돌려주고 이후 재평가한다. [직접 프롬프트 요청](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/acp/prompt.rs#L42-L52)에서 재개가 막히면 HTTP 503을 보낼 수 있다. 이 경로들에서 전역 선입선출 순서는 보장되지 않는다.

한 가지 예외가 있다. [러너 목록 조회](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/process/worker_registry.rs#L586-L614)는 읽지 못하는 개별 기록을 건너뛴다.
목록 조회 자체가 실패하면 위 워커 예약 코드가 레지스트리 기여분을 0으로 계산한다. 따라서 이 집계만으로는 장애 중 분리된 러너의 실제 수를 확정할 수 없다.

**Meteg 제안** — 데몬이 재시작한 뒤 저장된 점유 기록과 생존 프로세스를 대조한다. 대조에 실패하면 신규 실행을 보류하고 복구가 필요한 이유를 표시한다.
보드의 16개 세션, 실행 중인 워커, 동시 시작 수, 공급자별 요청 예산, 빌드·테스트 슬롯을 각각 관찰한다.
예를 들어 워커 상한이 8이라면 실행 중 5개, 시작 중 2개, 분리돼 살아 있는 1개로 이미 가득 찬다. 새 워커를 보류하면서 기존 러너 재연결은 허용한다.
이 수치는 계산 예시다. 운영 상한은 대기 시간, 메모리 최고치, 공급자 제한 응답, 검증 대기열을 함께 측정해 결정한다.

## 5. 두 화면이 같은 결과를 받는 방법

[터미널 뷰](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/live_ws.rs#L1-L19)는 조건이 맞으면 tmux의 출력을 공유 그리드에 반영하고, 그렇지 않으면 화면 캡처를 전송한다.
뷰어마다 WebSocket을 열되 별도 PTY를 만들거나 tmux에 새로 붙지 않는다. 입력 대상은 원래 패널로 제한한다.

[ACP 연결](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/acp_ws.rs#L125-L194)은 실시간 구독부터 등록한다. 저장된 이벤트를 읽는 사이에 새 이벤트가 생겨도 구독 채널에 들어오게 하기 위해서다.
[재생 처리](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/acp_ws.rs#L819-L865)는 `since` 이후의 프레임을 전송하며 보관 범위를 벗어난 커서에는 범위 상실을 알린다.
[러너의 완료 통지](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/acp_client/control.rs#L578-L625)는 로컬 요청 ID가 맞는지, 인계받은 턴이 유효한지 확인한다. [결과 전달 시점](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/acp_client/control.rs#L313-L354)에도 인계받은 턴의 소유권을 검사한다.

**Meteg 제안** — Tauri와 브라우저는 같은 Rust 데몬의 목록 요약을 구독하고 선택한 실행의 상세 로그만 연다.
공용 SSE에는 전역 이벤트 ID를 쓰고 상세 로그의 중복은 실행 시도별 순번으로 구별한다. 커서가 만료되면 현재 스냅샷과 그 시점의 전역 이벤트 ID를 함께 받아 이어간다.
턴 종료 시에는 변경 커밋과 검증 대상을 고정한다. 독립 검증기가 같은 커밋에서 실행한 명령, 종료 코드, 로그를 수집한 뒤 완료 여부를 판단한다.

## 6. 취소와 장애 복구가 경합할 때

[조건부 취소](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/acp/prompt.rs#L949-L1046)는 세션별 제출 잠금을 잡고 `if_turn_seq`로 대상 턴을 찾는다.
대상이 바뀌었다면 409를 돌려준다. 성공 응답 202는 취소 요청 접수 또는 진행 중을 뜻한다. 이에 따라 UI가 최종 중지 이벤트를 기다려야 한다.
[제어 연결 복구](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/supervisor/drain.rs#L744-L786)는 해당 워커가 여전히 같은 실행 권한을 갖는지 확인한다. 지원되는 러너에는 동일 프로세스로 재연결을 시도한다.

| Meteg에서 재현할 장애 | 기대 동작 |
|---|---|
| 데스크톱에 표시된 7번 턴의 취소가 브라우저에서 8번 턴을 시작한 후 도착 | 실행 시도와 턴 번호가 모두 일치할 때만 취소한다. 오래된 화면은 새 상태를 가져온다. |
| 취소가 저장된 직후 데몬이 종료 | 재시작 때 중지 의사를 먼저 확인하고 프로세스 종료를 확인한 뒤 슬롯을 반환한다. |
| 전송 직후 응답 유실 | 전달 여부를 대조하기 전까지 후속 실행을 보류한다. 사용자에게 확인되지 않은 요청 ID와 마지막 이벤트를 표시한다. |
| 워커 교체 뒤 이전 워커의 성공 통지 도착 | 이전 시도 이력과 실제 발생 비용만 기록한다. 재시도한 작업의 상태나 검증 결과가 바뀌지 않아야 한다. |

## 7. 원본 테스트가 확인하는 범위

| 테스트 원문 | 검증하는 조건 |
|---|---|
| [워커 용량](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/supervisor/launch.rs#L2877-L2968) | 기존 워커, 분리된 러너, 시작 예약이 상한에 반영된다. 재연결 예약은 추가 슬롯을 쓰지 않고, 거절된 예약은 남지 않는다. |
| [중복 전송](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/queue.rs#L1004-L1061) | 전달 완료된 ID로 다시 등록해도 큐가 비어 있고 워커의 명령 수가 늘지 않는다. |
| [실행 전 훅 실패](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/session_spawn.rs#L1401-L1519) | 테스트용 임시 작업 공간에서 실패 후 세션 행, 임시 경로, 정리 소유권 기록이 남지 않는지 검사한다. |
| [동시 기록 중 재생](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/event_store/replay.rs#L773-L791) | 페이지 상한을 읽은 뒤 다른 연결이 기록한 이벤트는 다음 조회에서 보인다. 현재 페이지의 행과 상한은 일치한다. |
| [오래된 취소](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/server/api/acp/prompt/tests.rs#L723-L762)와 [교체된 워커](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/supervisor/drain.rs#L1964-L2037) | 지난 턴의 중지를 거부하고, 이전 워커의 오류가 이벤트 저장소·구독·현재 상태에 반영되지 않는지 검사한다. |
| [명시적 중지](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/supervisor/drain.rs#L2087-L2126)와 [재시작 예산](https://github.com/agent-of-empires/agent-of-empires/blob/62dcab2be4792f95fb0962d923c3cb81abe115ae/src/acp/supervisor/drain.rs#L2234-L2272) | 중지 의사를 기록한 뒤 연결이 끊겨도 자동 재실행하지 않으며 일정 구간의 반복 재시작을 제한한다. |

Meteg의 통합 시험은 두 UI가 같은 16개 세션을 관찰하는 중에 연결 유실, 데몬 재시작, 중복 제출, 늦은 취소를 섞어 실행한다.
점유 상한 초과, 중복 프로세스, 누락된 실행 결과, 검증 커밋 불일치가 모두 0건인지 확인한다. 이 시험은 위 단위 테스트와 별도로 필요하다.
