# Nexus AI Gateway의 동시 호출 제어와 Meteg 적용안

분석 기준은 [enerBydev/nexus-ai-gateway의 d3adb676](https://github.com/enerBydev/nexus-ai-gateway/tree/d3adb67602fb402edddd9a113c0daaee8b30a4b9)이다.
핵심은 **응답 스트림이 끝날 때까지 실행 권한(permit)을 보유하는 Rust 구현**이다.
Meteg에는 이 수명 관리 방식을 적용하고, 전체 16개 상한은 모든 모델 요청이 거치는 단일 스케줄러에서 관리한다.

## 1. 어느 단위에서 제한하는가

[서버 초기화](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/main.rs#L385-L386)에서 만든 모델별 맵을 [Axum 요청에 공유](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/main.rs#L460-L464)한다.
[ModelSlot](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L13-L63)은 세마포어와 대기 수, 생성 당시 한도를 묶는다.
키는 대상 모델 문자열이다. 맵에 256개가 차면 추가 모델은 하나의 공용 슬롯을 쓴다.
[기본 설정](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/config.rs#L554-L565)은 모델당 실행 5개, 획득 대기 180초, 대기 한도 20개다.

| 조건 | 허용될 수 있는 동시 점유 수 | 이유 |
| --- | ---: | --- |
| 한 프로세스, 한 모델, 설정 고정 | 16 | 해당 모델의 한도를 16으로 설정 |
| 한 프로세스, 서로 다른 두 모델 | 32 | 각 모델에 16개씩 독립 배정 |
| 두 프로세스, 같은 모델 | 32 | 각 프로세스가 자체 메모리에서 한도 관리 |
| 한 프로세스, 같은 모델, 한도 16 → 8 | 24 | 이전 슬롯에서 16개를 보유한 채 새 슬롯에서 8개 획득 가능 |

위 숫자는 **보유 가능한 permit 수의 예**다. 실제 공급자에서 동시에 추론 중인 요청 수는 별도 관측이 필요하다.
공급자가 달라도 대상 모델 문자열이 같으면 슬롯을 공유할 수 있다. 한 계정이 여러 모델을 쓰면 계정 전체 예산은 따로 관리해야 한다.

## 2. 요청이 들어와서 빠져나갈 때까지

[라우터](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/mod.rs#L412-L448)는 별칭을 대상 모델로 변환하고 네이티브 Anthropic 경로를 분기한다.
나머지 요청은 [스트림 여부](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/mod.rs#L516-L552)에 따라 별도 핸들러가 처리한다.

1. [슬롯 조회](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L280-L329)에서 읽기 잠금으로 기존 슬롯을 찾고 필요할 때 쓰기 잠금으로 재확인한다.
   잠금은 슬롯을 복제한 뒤 해제하므로 대기 중 다른 모델의 조회를 막지 않는다.
2. [대기 등록](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L331-L349)에서 카운터를 먼저 올린다. 한도를 넘으면 즉시 되돌리고 거절한다.
   비어 있는 실행 슬롯이 있어도 이 검사를 거친다. 따라서 대기 한도 0은 모든 획득을 거절한다.
3. [획득](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L371-L413)에서 `timeout(acquire_owned())`의 결과를 받은 뒤 대기 수를 내린다.
   성공하면 permit, 남은 슬롯 수, 대기 수를 반환한다. 세마포어가 닫히면 내부 오류로 처리한다.
4. 큐 포화와 획득 시간 초과는 [HTTP 503](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/error.rs#L94-L104)으로 변환한다.
   [Retry-After](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/error.rs#L144-L150)는 [진입 시 대기 수로 계산](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L78-L105)한 `min(60, 5 + 2 × 대기 수)`초다.
   성공 응답의 `x-ratelimit-remaining`과 `x-ratelimit-queue-depth`는 획득 직후 관측값이다. 분당 요청·토큰 잔량은 별도다.

### 비스트리밍과 스트리밍의 수명 차이

- [비스트리밍](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/non_streaming.rs#L68-L107)은 루프 밖에서 한 번 획득한다.
  `_permit`은 재시도와 WebFetch 후속 요청을 아우른다. 함수가 정상 반환하거나 오류로 빠져나가면 Rust가 반납한다.
- [스트리밍](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L138-L198)은 `resilient_send_raw` 전에 획득한다.
  전송 전에 실패하거나 응답 스트림을 만들기 전에 오류가 나면 지역 변수가 정리된다.
  성공하면 `response.bytes_stream()`과 permit을 [SSE 변환기](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L291-L301)에 넘긴다.
- [hold_permit_for_stream](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L246-L266)이 permit을 소유하고 본문 조각을 전달한다.
  헤더나 첫 토큰을 받았을 때도 점유가 유지된다. 스트림을 끝까지 읽거나 래퍼를 폐기하면 반납한다.
  래퍼는 오류 항목도 그대로 전달한다. 오류를 받은 소비자가 읽기를 종료하고 스트림을 폐기해야 정리가 보장된다.
- [Anthropic 직접 전달](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/anthropic_passthrough.rs#L752-L831)도 `target_model`로 획득하고
  [같은 래퍼](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/anthropic_passthrough.rs#L551-L563)를 사용한다. 공급자별 어댑터에서 재사용할 만한 지점이다.

### 재시도와 대체 모델

[실제 전송](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/retry.rs#L754-L760)의 `first_byte_timeout`은 `req_builder.send()`가 응답 헤더를 받을 때까지 적용된다.
본문 수신 중에는 [조각 간 지연과 연결 유지 신호](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L358-L414)를 별도로 처리한다.
스트림 오류에 따른 [회로 차단기 결과 기록](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L1182-L1194)은 생성기 끝에서 실행한다.
외부에서 생성기를 중도 폐기하면 permit은 정리되어도 마지막 기록까지 실행된다는 보장은 없다.

[전송 루프](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/retry.rs#L687-L783)는 회로 차단기 상태와 전송 오류를 확인한다.
[첫 바이트 지연과 HTTP 오류 처리](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/retry.rs#L817-L950)에 따라 대기 후 재시도하거나 대체 모델로 바꿀 수 있다.
스트리밍 핸들러는 루프 진입 전에 모델 A로 한 번 획득한다. B로 전환해도 B의 슬롯을 새로 획득하지 않는다.
[응답 헤더](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L204-L222)는 실제 대상 B를 표시할 수 있지만 permit은 A에 남는다.
B가 이미 한도에 도달해도 추가 요청을 받을 수 있고, 재시도 대기 중에는 네트워크 호출 없이 A를 점유한다.
따라서 이 구현에서 모델별 permit 수와 실제 HTTP 전송 시도 수는 다를 수 있다.

## 3. 원본 테스트와 별도 재현

| 원본에서 확인한 테스트 | 확인하는 성질 | 추가로 검증할 부분 |
| --- | --- | --- |
| [대기 수와 포화](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L423-L501) | 빈 슬롯 획득, 한도 0, 큐 포화와 거절 | 획득 도중 외부 취소 |
| [설정 다시 읽기](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L527-L553) | 한도 5 → 2 → 5 적용, 기존 permit 유효성 | 이전·신규 슬롯을 합친 동시 사용량 |
| [스트림 수명](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L1215-L1249) | 첫 항목 뒤에도 점유, 끝까지 읽거나 중도 폐기 시 반납 | 실제 HTTP 연결 종료, 공급자의 취소 확인 |

위 테스트는 소스를 검토했다. 별도로 같은 커밋의 `ModelSlot`과 `acquire_model_permit` 코드를 추출하고
오류 타입만 대체한 임시 Tokio 프로그램에서 다음 두 경우를 실행했다. 이 실험의 관측 대상은 함수 내부 상태다.

1. **설정 변경 시 24개 동시 보유.** 동일 키에서 한도 16으로 16개를 획득해 벡터에 유지했다.
   한도를 8로 바꿔 다시 8개를 획득했다. 벡터 길이는 24였다. 새 슬롯을 만들어도 이전 참조는 살아 있다.
2. **대기 취소 후 빈 슬롯에 진입 실패.** 실행·대기 한도를 각각 1로 두고 첫 permit을 확보했다.
   두 번째 획득의 내부 제한은 60초로 두고, 외부에서 5ms만 기다린 뒤 해당 Future를 폐기했다.
   첫 permit을 반납한 뒤에도 `free=1 waiting=1`이 관측됐고 다음 획득은 거절됐다.
   대기 수 감소가 `.await` 뒤에 있어 Future가 도중에 폐기되면 실행되지 않는다.
   실제 클라이언트 연결 종료가 항상 이 경로를 밟는지는 서버 통합 테스트가 필요하다.

## 4. Meteg의 전체 16개 제한

- **하나의 발송 경로.** 데스크톱과 브라우저는 같은 Rust 데몬에 작업을 제출하고 결과를 구독한다.
  구현자, 검증자, 하위 에이전트의 공급자 호출을 모두 이 경로에 둔다. 독립 CLI의 직접 호출은 별도 프록시를 거쳐야 집계할 수 있다.
  데몬을 여러 개 실행하면 전역 조정자가 필요하다. 한 프로세스 구성에서는 중복 기동을 차단한다.
- **시도별 승인.** 실제 전송 직전에 전체 16개, 공급자 계정, 대상 모델의 여유와 분당 요청·토큰 예산을 함께 검사한다.
  단일 스케줄러에서 조건을 모두 만족하는 항목만 한 번에 예약한다. 특정 모델을 기다리며 전역 슬롯을 선점하지 않는다.
  프로젝트별 큐를 순환하며 다음에 실행 가능한 항목을 고른다. 빌드·테스트 프로세스는 별도 한도로 관리한다.
- **반납과 취소.** 대기 등록과 실행 예약 각각에 Rust `Drop` 가드를 둔다. 실행 가드는 본문 종료 또는 폐기까지 유지한다.
  UI 구독 해제와 작업 취소를 분리한다. 마지막 UI가 닫혀도 데몬은 스트림을 소비하고 명시적 작업 취소 시 전송을 중단한다.
- **재시도.** 실패한 응답 본문을 정리한 후 실행 슬롯을 반납한다. 429의 `Retry-After`와 지수 백오프를 반영해 다시 대기시킨다.
  대체 모델도 새 시도로 승인한다. 이미 전달한 토큰이나 실행한 도구가 있으면 자동 재전송으로 결과가 중복되지 않게 한다.
- **한도 축소.** 같은 활성 카운터에서 목표 한도만 변경한다. 16 → 8로 줄이면 기존 호출이 7개 이하가 될 때까지 새 전송을 보류한다.

### 통과 기준

[루프백 HTTP 실험](../../experiments/parallel-calls/ADMISSION.md)에서 한 프로세스의 16개 스트림, 17번째 대기, 정상 종료·취소·429 이후 슬롯 회수를 확인했다.
아래는 UI와 공급자별 정책까지 연결한 뒤 적용할 통합 기준이다.

가짜 HTTP 공급자가 첫 조각을 보낸 뒤 본문 종료를 보류하게 한다. 두 UI에서 서로 다른 모델로 합계 17개를 제출한다.
공급자에서 16개가 동시에 열린 것을 확인하고, 하나를 끝내기 전에는 17번째 요청이 도착하지 않아야 한다.
본문 종료·스트림 오류·명시적 취소를 각각 시험한다. 남은 대기 항목이 있으면 반환한 한 자리만 다시 사용해야 한다.
대기 중 취소, 429 재시도, 모델 변경, 설정 축소도 각각 반복하고 종료 후 대기 수와 실행 수가 모두 0인지 확인한다.

시도별 ID와 모델, 전송 시작, 본문 종료·폐기 원인을 기록하고 `[전송 시작, 종료)` 구간의 최대 중첩을 계산한다.
검증 가능한 상한은 데몬이 관리하는 동시 HTTP 호출 16개다. 공급자가 연결 종료 후에도 계속 수행하는 추론은 공급자 측 관측이 필요하다.
