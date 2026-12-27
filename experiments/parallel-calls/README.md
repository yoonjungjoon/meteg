# Meteg에서 모델 요청 16건을 동시에 처리하는 방법

[전체 아키텍처](../../ARCHITECTURE.md) · [구현 계획](../../IMPLEMENTATION.md) · [17번째 대기·취소·429 실험](ADMISSION.md)

2026-12-27 조사 · [작업 분배 설계](../../docs/design/2026-12-27-agent-orchestration-design-v0.0.1.md) · [공용 UI](../../UI.md) · [로컬 Rust 실험](src/main.rs)

**요청 16건이 동시에 진행되는 구조는 한 프로세스로 구현할 수 있다.** 모델 서버에 요청을 보낸 뒤 응답을 기다리는 동안 다른 요청을 진행한다. 한 대화의 답변을 16개로 복제할 필요는 없다. 각 요청은 자기 대화 이력과 작업 ID를 가진다.

## 1. 어떤 의미의 16인가

| 관측한 것 | 확인 가능한 사실 | 추가로 필요한 증거 |
|---|---|---|
| 세션 16개 | 독립된 대화 16개를 관리한다 | 각 세션에서 실제로 요청한 시각 |
| 작업자 16개 | 도구 실행, 입력 대기, 모델 호출 등을 병행한다 | 모델 호출만 집계한 구간 |
| 동시 HTTP 요청 16건 | 응답이 끝나지 않은 요청 구간 16개가 겹친다 | 공급자의 내부 대기열과 실행 중 요청 수 |
| 추론 서버에서 실행 16건 | 서버가 16건을 실행 중으로 집계했다 | 각 요청의 지연과 처리량. 처리 속도는 별도 측정한다 |

특정 개발자를 식별할 링크가 없어 아래는 독립적인 공개 사례를 근거로 한 추정이다.

- [한정수 개발자의 글](https://kr.linkedin.com/posts/ryan-js-han_%EC%9D%8C%EC%84%B1-%EC%9E%85%EB%A0%A5speech-to-text-%EC%95%B1%EC%97%90-%EB%8F%88-%EC%93%B0%EC%A7%80-%EB%A7%88%EC%84%B8%EC%9A%94-%EC%9A%94%EC%A6%98-%EB%8C%80%ED%98%95-activity-7492184156924407808-Ntc3)에는 세 프로젝트의 Claude Code 세션 16개와 Hermes 에이전트들을 함께 운영했다는 설명이 있다. 사람의 응답을 기다리는 작업도 있었다. 이 글은 실제 API 동시 요청 수나 Hermes가 Claude를 지휘했다는 근거까지 제공하지 않는다.
- [Claude Code Dynamic Workflows](https://code.claude.com/docs/en/workflows#behavior-and-limits)는 스크립트로 하위 에이전트를 배정한다. 기본 동시 상한은 최대 16개이고 CPU 가용량에 따라 낮아진다. 프롬프트 캐시를 공유하는 작업은 시작 시각이 엇갈릴 수도 있다. 이 숫자만으로 특정인이 사용한 도구를 확정할 수 없다.
- [Anthropic의 C 컴파일러 실험](https://www.anthropic.com/research/building-c-compiler)은 에이전트별 컨테이너와 Git 복제본, 중앙 저장소, 작업 선점 파일을 사용했다. 16개가 같은 결함에 몰리자 서로의 변경을 덮었다. 작업 분해와 반례를 찾는 검사가 중요하다는 사례다.
- 실제 모델 요청의 동시 실행을 확인하기 좋은 사례는 [개인이 공개한 DGX Spark + vLLM 측정](https://github.com/NathanMaine/NVIDIA-DGX-Spark-with-vLLM/blob/main/docs/BENCHMARKS.md#L35-L53)이다. [호출 스크립트](https://github.com/NathanMaine/NVIDIA-DGX-Spark-with-vLLM/blob/main/scripts/sustained_load.py#L21-L45)에서 긴 코드 생성 요청 16건을 병렬 발행하고, 작성자는 10초 간격의 서버 로그 여섯 번에서 모두 실행 중 16건을 관측했다고 보고했다. 특정 장비·모델의 사례이므로 다른 서비스에서 같은 처리량을 기대할 근거로 쓰지 않는다.

## 2. Meteg에 적용할 구조

두 화면이 하나의 Rust 서비스에 연결되는 [기존 설계](../../UI.md)를 유지한다. 동시 요청 수는 **모든 실제 모델 호출이 통과하는 위치**에서 제어한다.

```text
Tauri 창 / 브라우저 ── 같은 작업 생성 API와 상태 구독
         ↓
metegd ── 중복 명령 차단, 세션별 이력, 작업 배정
         ├─ 모델 호출 대기열 → 제공자별 요청·토큰 예산 → 전체 동시 요청 16개
         ├─ 쓰기 작업 대기열 → 대상 경로·계약 충돌 점검 → 독립 worktree
         └─ 검사 대기열 → CPU·메모리 예산 → 통합 후보 검증
```

1. **세션과 호출을 분리한다.** 예를 들어 작업자 16개 중 4개가 테스트하고 3개가 승인 대기라면, 작업자마다 모델 호출 한 건만 허용할 때 나머지 9개만 호출할 수 있다. 병렬 처리할 독립 작업이 충분해야 한다. 필요한 작업이 없으면 슬롯을 비워 둔다.
2. **두 종류의 상한을 둔다.** 전체 모델 요청 상한은 16, 같은 저장소에서 동시에 변경하는 작업자는 우선 2개로 가정한다. 읽기 전용 분석과 반증은 별도 폴더가 없어도 동일 기준 커밋의 고정된 사본을 사용한다. 무거운 빌드도 별도 상한을 둔다. 이 숫자는 초기 실험값이다.
3. **공통 호출 경로를 선택한다.** Rust가 직접 모델을 호출하거나, 외부 CLI가 공식적으로 지원하는 공통 게이트웨이로 요청을 보낼 때 실제 HTTP 동시 수를 제어할 수 있다. Pi나 Claude Code가 자체적으로 API에 접속한다면 외부의 세마포어는 CLI 실행 수만 센다. 내부 재시도와 자식 호출이 보이지 않으면 화면에 ‘실제 호출 수 미확인’으로 표시한다.
4. **호출 시점에만 자원을 점유한다.** 요청을 보내기 직전 [Tokio 세마포어](https://docs.rs/tokio/latest/tokio/sync/struct.Semaphore.html)에서 허가를 얻고, 본문 또는 스트림의 마지막 조각·오류·취소까지 유지한다. 응답 헤더가 왔다고 돌려주면 긴 스트림이 계속 쌓인다. 도구 실행, 사람의 승인 대기, 재시도 전 대기 중에는 반환한다.
5. **검증과 승인은 중앙에서 처리한다.** 작업자가 같은 결과를 두 화면에 보고해도 실행 시도와 후보 SHA를 기준으로 한 번만 반영한다. UI는 전체 로그를 한 번에 그리지 않고 입력 대기·실패·검증 완료부터 보여 준다.

### 16개를 유지하기 위한 예산

평균 HTTP 응답에 30초가 걸리고 16개를 계속 채운다면 정상 상태에서 분당 약 `16 × 60 ÷ 30 = 32`건이 필요하다. 호출당 한도에 계상되는 입력 4,000토큰과 출력 1,000토큰을 가정하면 분당 입력 약 128,000토큰, 출력 약 32,000토큰이다. 가정에 따른 용량 계산이며 실측 사용량이 아니다. 시작 시 한꺼번에 몰리는 요청과 재시도도 고려한다.

[Anthropic](https://platform.claude.com/docs/en/api/rate-limits)과 [OpenAI](https://developers.openai.com/api/docs/guides/rate-limits)의 한도 집계 방식이 다르다. 실제 모델과 계정의 분당 요청·토큰 한도, 적용되는 동시 요청 제한, 사용 예산을 모두 확인한다. 일시적 429는 공급자가 지시한 대기 시간을 존중하고 재시도 횟수를 제한한다. 사용 예산 소진은 재시도로 해결되지 않는다.

### 실제로 16건이 겹쳤는지 확인하기

- 요청 시도별로 `session_id`, `attempt_id`, `request_id`, 대기열 진입, 송신 시작, 첫 토큰, 응답 종료 시각과 결과를 기록한다. 재시도는 새 요청 ID를 부여한다.
- 대기열은 빼고 `[송신 시작, 응답 종료)` 구간을 겹쳐 센다. 동시 시각에는 종료를 먼저 처리한다. 세션 수는 별도로 집계한다.
- 최고 동시 수, 16개를 유지한 시간 비율, 첫 토큰 지연, 429 비율, 수락된 변경당 비용을 함께 본다. 내부 추론 수는 공급자가 노출하는 경우에만 별도로 보고한다.

## 3. GitHub에서 읽을 순서

| 참고할 프로젝트 | 먼저 읽을 코드와 적용 범위 |
|---|---|
| [vLLM](https://github.com/vllm-project/vllm) | [Rust 벤치마크](https://github.com/vllm-project/vllm/blob/424e88f0f5a071e36713381c4f0addf935f0bdf5/rust/src/bench/src/benchmark.rs#L961-L1064)에서 요청 도착 시각, 세마포어 대기와 실제 송신을 나눈다. |
| [Nexus AI Gateway](https://github.com/enerBydev/nexus-ai-gateway) | [모델별 대기열](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/concurrency.rs#L277-L398)과 [응답 스트림에 허가를 묶는 Rust 코드](https://github.com/enerBydev/nexus-ai-gateway/blob/d3adb67602fb402edddd9a113c0daaee8b30a4b9/src/proxy/streaming.rs#L246-L266). |
| [OpenAI Cookbook](https://github.com/openai/openai-cookbook) | [분당 요청·토큰 예산과 재시도](https://github.com/openai/openai-cookbook/blob/a85a3b042f954d21f156d561590626688a096816/examples/api_request_parallel_processor.py#L188-L304)를 모든 작업자가 공유하는 Python 예제. |
| [SWE-CI](https://github.com/SKYLENAGE-AI/SWE-CI) | [작업자 16개 설정](https://github.com/SKYLENAGE-AI/SWE-CI/blob/main/config.toml#L31-L36)과 [프로세스 풀](https://github.com/SKYLENAGE-AI/SWE-CI/blob/main/src/swe_ci/benchmark/run.py#L233-L251). [실행 조건](https://github.com/SKYLENAGE-AI/SWE-CI/blob/main/README.md#L73-L84)에서 모델 API가 지원하는 동시 요청 수를 따로 명시한다. |
| [Agent of Empires](https://github.com/agent-of-empires/agent-of-empires) | Rust에서 [저장소별 worktree 생성 잠금](https://github.com/agent-of-empires/agent-of-empires/blob/v1.31.0/src/git/worktree/create.rs#L81-L153)과 [웹에서 기존 세션에 연결하는 방식](https://github.com/agent-of-empires/agent-of-empires/blob/v1.31.0/src/server/live_ws.rs#L1-L18). |
| [Chimaera](https://github.com/martinappberg/chimaera) | [Tauri 2가 브라우저와 같은 Rust 데몬과 UI를 공유](https://github.com/martinappberg/chimaera/blob/main/crates/chimaera-app/src/main.rs#L1-L5)하고 [창과 독립적으로 실행](https://github.com/martinappberg/chimaera/blob/main/crates/chimaera-app/src/main.rs#L86-L91)한다. UI는 Svelte 5다. |

## 4. 로컬 재현

프로젝트 루트에서 아래를 실행한다. 처음 빌드할 때 Cargo 의존성을 내려받는다. 실험은 로컬 임시 포트만 사용하고 모델 API나 키를 사용하지 않는다.

```sh
cargo run --locked --manifest-path experiments/parallel-calls/Cargo.toml
```

[실험 코드](src/main.rs)는 조건마다 32개의 요청을 준비하고, Axum 서버가 첫 조각을 보낸 후 마지막 조각을 약 100ms 늦게 보낸다. 클라이언트는 허가를 얻은 뒤 본문을 전부 읽을 때까지, 서버는 핸들러에 들어와 마지막 조각을 만들 때까지 수를 센다. 두 개의 Tokio 작업 스레드를 사용했다.

| 동시 상한 | 완료한 요청 | 클라이언트 최고 동시 수 | 서버 최고 동시 수 |
|---:|---:|---:|---:|
| 1 | 32 | 1 | 1 |
| 4 | 32 | 4 | 4 |
| 16 | 32 | 16 | 16 |

최종 코드로 3회 반복해 동일한 결과를 확인했다. 이 실험은 **HTTP 요청이 실제로 겹치는지** 확인한다. LLM 모델 추론, 실제 상용 서비스의 허용량, 토큰 비용, 에이전트 16개의 품질 향상은 측정하지 않았다.
