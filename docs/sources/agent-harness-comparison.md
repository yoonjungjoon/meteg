# OpenCode, Hermes, Pi 비교

**목표는 여러 에이전트가 나눠 만든 결과를 언제 믿고 다음 작업으로 넘길지 정하는 것이다.** 이번 비교에서는 한 저장소에서 독립된 두 변경을 만들고 검증하는 일을 기준으로 삼았다. 코드 분석과 문서 조사에도 같은 구조를 적용할 수 있다.

[Hermes의 Swarm 구성](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/hermes_cli/kanban_swarm.py#L184-L257)은 작업을 나누는 출발점이다. Meteg은 요청 단위의 상한을 직접 통제하기 위해 Rust가 모델 호출을 맡는다. Pi는 외부 실행기와의 호환성을 실험할 때, OpenCode는 실행 도중 지시를 바꾸거나 실패한 작업자에게 추가 수정을 요청할 때 참고한다.

- [모델 요청 16건을 병렬로 실행하는 방법](../../experiments/parallel-calls/README.md)에서 공개 사례, 참고할 GitHub 코드, Rust 실험을 확인할 수 있다.
- [UI 기술 선택과 동시 접속 검토](../../UI.md)에서 Rust 서버, 데스크톱과 브라우저가 공유하는 TypeScript UI, Tauri 대안과 동시 승인 실험을 다룬다.
- [작업 분배와 검증 설계](../../docs/design/2026-12-27-agent-orchestration-design-v0.0.1.md)에서 분배 규칙, 상태 전이, 권한, 재시도, 완료 조건을 다룬다.
- [재현 실험 4개](../../experiments/README.md)에서 제품별 동작과 Git 통합 실패 사례를 확인할 수 있다.

## 어떤 부분을 가져올까

| 기준 | OpenCode | Hermes Agent | Pi |
|---|---|---|---|
| 중심 단위 | 대화 세션과 비동기 작업 | 단기 위임과 영속 작업 카드 | 모델 실행 루프, 세션, 호스트 확장 |
| 분배 | 역할을 지정해 자식 세션 시작. 같은 ID로 추가 지시 | 짧은 작업은 `delegate_task`, 의존성이 긴 작업은 Kanban | CLI 확장 예제에서 단일·병렬·순차 실행. 호스트가 정책을 선택 |
| 결과 회수 | 부모 수신함에 상태와 본문을 전달 | 구조화된 반환값, 검사 기록, 카드의 실행 이력과 산출물 | CLI의 JSONL 이벤트, SDK의 이벤트 구독, 실험용 Durable의 작업 그래프 |
| 같은 파일을 쓸 때 | 일반 자식은 부모 작업 위치를 공유 | 단기 위임의 worktree 분리 옵션과 Kanban 작업 공간을 구분 | 별도 프로세스에서도 작업 경로가 같을 수 있음 |
| 검증할 때 | 대화가 끝나도 백그라운드 작업이 남았는지 확인 | 완료 호출과 승인 판정을 구별. PR 계약은 증거 확인 가능 | 실행 정지, 도구 오류, 리뷰 결과를 각각 확인 |
| 우선 적용할 상황 | 장시간 대화와 여러 클라이언트, 작업 중 개입 | 역할별 대기열, 장애 복구, 반려·재검토 | 작은 개인용 실행기, 직접 정의한 분배·검증 규칙 |
| 직접 맡아야 할 일 | 파일 격리와 세션 간 의존성, 통합 판정 | 검증자가 잘못된 상태 전이를 요청할 때 차단 | 프로세스 관리, 지속성, 권한 격리, 통합 판정 |

**선택 기준**은 어느 층을 직접 운영하고 싶은가다. 당장 보드에서 여러 역할을 돌려 보려면 Hermes Kanban이 가장 가깝다. Pi를 실행기로 두면 작은 조정기로 작업 분배를 시험하기 쉽다. CLI 내부의 재시도까지 포함한 요청 수를 통제하려면 공통 전송 경로가 필요하다. 여러 화면에서 같은 세션을 이어가는 경험이 핵심이라면 OpenCode 서버와 클라이언트를 먼저 검토할 만하다. 세 제품을 동시에 구동할 필요는 없다.

## 세 도구의 완료 신호를 실제로 확인한 결과

| 확인 대상 | 관찰 결과 | 설계에 반영할 규칙 |
|---|---|---|
| [OpenCode 결과 전달](../../experiments/opencode_completion.mjs) | 남은 셸 작업을 입력하자 알림의 메타데이터는 `completed`, 본문은 `running`이었다. 결과 텍스트 없이도 완료 알림을 만들었다. | 결과 수신, 작업 종료, 산출물 확보를 따로 기록한다. |
| [Hermes 기본 Swarm](../../experiments/hermes_gate.py) | 검증자가 실패라고 적고 `complete_task`를 호출하면 종합자가 `ready`가 됐다. `block_task`를 호출하면 `todo`에 머물렀다. | 필수 판정이 없거나 실패하면 후속 작업을 열지 않는다. |
| [Pi Durable의 검토 훅](../../experiments/pi_review.sh) | 공식 예제의 검토 작업만 실패로 바꿨을 때 원래 입력은 `done`이 됐다. | 검토 서비스 장애와 명시적 승인을 구분한다. |
| [독립된 두 Git 변경](../../experiments/merge_gate.py) | 두 브랜치에서 같은 검사가 통과하고 충돌 없이 병합됐다. 합친 코드에서는 금액 0이 사라졌다. | 배포할 후보와 같은 코드에서 검증을 다시 수행한다. |

위 결과는 특정 버전에서 **어떤 사건이 어떤 상태를 바꾸는지** 확인한 것이다. 각 제품이 자동으로 잘못된 코드를 병합한다는 의미는 없다. 세 제품의 실모델 품질·비용·속도 순위도 측정하지 않았다.

## 1. OpenCode에서 볼 부분은 자식 세션과 결과 회수다

**기본 흐름.** [실행 루프](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session/runner/llm.ts#L255-L347)는 보류 중인 입력, 컨텍스트 크기와 압축, 모델 호출과 다음 단계를 조정한다. [실행 조정기](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session/run-coordinator.ts#L6-L79)는 같은 키의 실행을 직렬화하고 다른 키는 동시에 진행한다. [메시지와 수신함](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session/sql.ts#L31-L159)은 세션별로 저장된다. 한 작업자에게 추가 지시를 보내면서 다른 작업자를 계속 실행하기 좋은 구조다.

**분배와 회수.** [v2의 subagent 도구](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/tool/plugin/subagent.ts#L33-L146)는 역할·설명·프롬프트를 받고 즉시 `sessionID`를 반환한다. 새 자식 대화에는 필요한 맥락을 직접 제공한다. 후속 호출은 직계 자식인지 확인하고 같은 대화를 이어갈 수 있다. [결과 전달 코드](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session/execution/subagent-report.ts#L137-L230)는 알림 ID로 부모 수신함에 결과를 넣고 부모를 깨운다.

**실제로 주의할 경계.** [전달 함수](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session/subagent-completion.ts#L84-L124)는 한 차례 응답이 끝난 상태와 미종료 백그라운드 작업을 따로 표현한다. [공식 통합 테스트](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/test/subagent-idle-e2e.test.ts#L481-L535)에도 셸 종료 전후로 보고가 두 번 도착한다. Meteg에서는 이벤트 ID로 중복을 걸러내고 자체 실행기가 추적하는 필수 작업이 전부 끝난 뒤 산출물을 동결한다. 알림 문장을 파싱해 승인하지 않는다.

**어디까지 확장할까.** [SDK](https://opencode.ai/docs/build/sdk/)는 애플리케이션 안에 서버를 띄울 수 있고 [별도 클라이언트](https://opencode.ai/docs/build/client/)는 실행 중인 서버에 연결한다. 일반 자식 세션은 [부모 위치와 세션 권한을 상속](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session.ts#L323-L376)한다. 병렬 쓰기는 조정기가 작업별 worktree를 만들고 각각의 경로로 독립 세션을 열어야 한다. [권한 규칙](https://opencode.ai/docs/permissions/)에서 역할 호출 권한과 파일·셸 권한을 따로 관리한다.

**읽어 볼 만한 응용.** [Code Mode 가이드](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/tool/plugin/codemode-agents.md#L122-L169)는 파일별 조사 결과가 들어오는 대로 각 발견을 다른 에이전트에게 반증하게 한다. [같은 작업자에게 실패 로그를 돌려주는 예시](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/tool/plugin/codemode-agents.md#L29-L66)도 있다. 이 경로는 [기능 플래그](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/schema/src/config/flag.ts#L6-L30)가 붙은 실험 기능이다. 일반 `subagent`와 구분한다.

> 버전 주의. [v1의 task](https://github.com/anomalyco/opencode/blob/v1.19.6/packages/opencode/src/tool/task.ts#L24-L117) 예제는 v2와 인자와 기본 실행 방식이 다르다. 조사 시점에 v2 [웹 문서](https://opencode.ai/docs/tools/#subagent)의 기본 중첩 깊이는 1이었지만 [v2.6.7 코드](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session/subagent-depth.ts#L7-L22)와 [테스트](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/test/tool-subagent.test.ts#L408-L488)는 2였다. 첫 버전은 조정기만 작업을 배정하도록 명시한다.

## 2. Hermes에서 볼 부분은 작업 카드와 검증 계약이다

**두 종류의 위임.** [대화 루프](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/agent/conversation_loop.py#L1-L63)는 한 턴의 모델 호출, 도구 실행, 재시도와 압축을 맡는다. 이 안의 [단기 위임](https://hermesagent.com/docs/user-guide/features/delegation)은 각 자식에게 목표·맥락·출력 형식을 주고 결과를 모은다. 반면 [Kanban](https://hermesagent.com/docs/user-guide/features/kanban)은 카드와 의존 관계를 SQLite에 남겨 다음 세션에서도 진행한다. 간단한 병렬 조사에는 단기 위임, 담당자 변경과 재검토가 필요한 구현에는 보드가 어울린다.

**검사를 어디까지 믿을까.** [구조 검증](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/agent/subagents/child_run.py#L650-L705)은 형식이 맞지 않는 답변의 교정을 최대 한 번 시도한다. [검사 기록 수집기](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/agent/subagents/receipts.py#L222-L286)는 도구 이력으로 어떤 검사를 마지막 수정 이후 실행했는지 추정한다. 공유 공간에서 함께 결과를 반환한 작업자의 기록은 보수적으로 처리한다. 셸을 통한 모든 쓰기나 이후 다른 작업의 변경까지 이력만으로 포착하기는 어렵다. [단기 위임의 worktree 격리](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/agent/subagents/child_run.py#L544-L562)는 선택 사항이고 생성 실패 시 공유 폴더로 돌아갈 수 있다.

**영속 분배.** [Swarm 구성 코드](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/hermes_cli/kanban_swarm.py#L106-L257)는 계획 카드 → 병렬 작업자들 → 검증자 → 종합자를 한 트랜잭션에서 만든다. 계획 카드는 즉시 완료되며 공유 메모를 두는 곳으로 남는다. [claim_task](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/hermes_cli/kanban_db.py#L2120-L2152)는 실행 자격을 다시 확인하고 담당 실행에 기한을 둔다. [complete_task](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/hermes_cli/kanban_db.py#L2589-L2664)의 실행 소유권 확인은 이전 시도의 늦은 결과를 거르는 데 참고할 만하다.

**두 가지 수락 방식.**

- 일반 Swarm에서 검증자는 증거가 부족하면 차단하라는 지시를 받는다. [후속 카드 승격 코드](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/hermes_cli/kanban_db.py#L1982-L2018)는 선행 카드의 상태를 검사한다. 실험에서는 검증자가 이 지시와 모순되는 완료 요청을 보냈다. 실패 메타데이터가 남아도 후속 작업은 열렸다. 실제 모델이 이런 요청을 보낼 빈도는 알 수 없다.
- [PR 완료 계약](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/hermes_cli/kanban_pr_acceptance.py#L138-L216)을 선택하면 PR 주소와 저장소, 현재 커밋, 필수 CI를 조회하고 수집 도중 코드가 바뀌었는지 재확인한다. 이 구조를 로컬 통합 후보에도 적용할 가치가 있다. 실험에서는 PR 주소 누락 거부까지만 확인했다.

**개인화.** 수정과 검토를 반복할 때는 [같은 카드의 리뷰 단계](https://hermesagent.com/docs/user-guide/features/kanban-worker-lanes)를 참고한다. [사용자 메모리](https://hermesagent.com/docs/user-guide/features/memory)에는 반복되는 선호, [스킬](https://hermesagent.com/docs/user-guide/features/skills)에는 검증된 절차를 둔다. 업무 중 나온 가설과 특정 커밋에서 통과한 검사 결과는 해당 실행에만 보관한다.

## 3. Pi에서 볼 부분은 작게 조립할 수 있는 실행기다

**한 작업자의 내부.** [기본 에이전트 루프](https://github.com/earendil-works/pi/blob/v1.12.0/packages/agent/src/agent-loop.ts#L172-L312)는 모델 응답과 도구 실행을 반복한다. [컨텍스트 변환](https://github.com/earendil-works/pi/blob/v1.12.0/packages/agent/src/agent-loop.ts#L393-L411)과 [도구의 순차·병렬 실행](https://github.com/earendil-works/pi/blob/v1.12.0/packages/agent/src/agent-loop.ts#L518-L540)을 구분한다. [코딩 세션](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/how-pi-works.md)은 현재 대화 가지를 골라 모델에 전달한다. 한 작업자의 대화 분기와 여러 작업 사이의 의존성은 별개로 저장하는 편이 좋다.

**기본 CLI와 확장.** [공식 서브에이전트 예제](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/examples/extensions/subagent/README.md)는 선택해서 붙이는 확장이다. [실행 코드](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/examples/extensions/subagent/index.ts#L389-L559)는 각 작업에 별도 Pi 프로세스를 만들어 JSON 이벤트를 읽는다. [병렬·순차 처리](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/examples/extensions/subagent/index.ts#L707-L853)는 예제 기준 일괄 8건, 동시 4건까지다. 직렬 체인의 이전 답변은 다음 프롬프트에 들어간다. 프로세스마다 대화는 나뉘지만 작업 폴더는 호스트가 지정해야 한다.

**직접 붙일 지점.** [JSON 이벤트 문서](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/json.md#L13-L68)에서 `message_end`는 메시지 하나의 끝, `agent_end`는 내부 실행 한 번의 끝, `agent_settled`는 자동 재시도와 대기 중 작업까지 끝난 시점이다. 별도 Pi 연동 실험은 일회성 JSONL부터 시작하고, 실행 중 개입이 필요해지면 [RPC](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/rpc.md)를 검토한다. 외부 Pi 작업자 내부에서 도구·컨텍스트를 직접 바꿔야 하면 [SDK](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/sdk.md)가 적합하다.

**실험용 Pi Durable.** [별도 패키지](https://github.com/earendil-works/pi/blob/v1.12.0/packages/durable/README.md)는 실행 상태와 대화, 자식 작업을 저장한다. [병렬 예제](https://github.com/earendil-works/pi/blob/v1.12.0/packages/durable/test/examples/42-parallel-children.ts#L39-L61)는 B가 먼저 끝나도 키별로 결과를 조립했고, [재개 예제](https://github.com/earendil-works/pi/blob/v1.12.0/packages/durable/test/examples/22-subagent-background.ts)에서는 저장소를 다시 열어 결과를 한 번 받았다. 강제 종료 후 모든 외부 작업을 정확히 한 번만 실행한다는 보장은 이 실험에서 확인할 수 없다.

[검토 예제](https://github.com/earendil-works/pi/blob/v1.12.0/packages/durable/test/examples/45-review-on-yield.ts#L24-L55)의 `onYield`는 검토 중 응답 확정을 미루고 `continue`로 재작업을 지시한다. [구현](https://github.com/earendil-works/pi/blob/v1.12.0/packages/durable/src/harness/generation.ts#L995-L1024)에서는 유효한 재작업 지시가 없으면 응답을 끝낼 수 있고, 재작업 시 턴 카운터를 초기화한다. 재검토 횟수와 비용 한도는 조정기가 맡는 것이 좋다.

## 추가로 읽을 설계

[OpenAI Symphony의 공개 사양](https://github.com/openai/symphony/blob/main/SPEC.md#8-polling-scheduling-and-reconciliation)은 이슈별 작업 공간, 동시 실행 상한, 작업자 상태와 외부 이슈 상태를 주기적으로 대조하는 방식을 설명한다. 데몬으로 확장할 때 특히 유용하다. 우선은 로컬 보드 하나를 기준으로 운영하고, 외부 이슈 트래커가 필요해졌을 때 이 구조를 가져온다.

## 조사 기준

2026-12-27에 확인한 [OpenCode v2.6.7](https://github.com/anomalyco/opencode/releases/tag/v2.6.7) `e78283a2217c`, [Nous Research Hermes Agent v1.1.1](https://github.com/NousResearch/hermes-agent/releases/tag/v1.1.1) `4f19896848cf`, [Pi v1.12.0](https://github.com/earendil-works/pi/releases/tag/v1.12.0) `145f6b3a1f92`를 기준으로 했다. 링크된 온라인 설명은 바뀔 수 있어 동작이 엇갈리는 부분은 태그의 코드와 테스트를 우선했다. Symphony는 비교를 돕기 위한 사양만 읽었다.
