# Hermes Agent에서 배울 작업 분배와 검증

[Meteg 아키텍처](../../ARCHITECTURE.md) · [실험 코드](../../experiments/hermes_gate.py) · [공식 Kanban 설명](https://hermesagent.com/docs/user-guide/features/kanban)

분석 기준은 [NousResearch/hermes-agent v1.1.1](https://github.com/NousResearch/hermes-agent/tree/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec)이다. 아래 경로는 같은 커밋에 고정했다. 소스와 상류 테스트를 읽고 로컬에서 별도 SQLite 보드로 완료 경로를 실행했다.

**가장 중요한 설계 선택은 병렬 작업을 여는 조건과 결과를 믿는 조건을 각각 두는 것이다.** 짧은 위임의 동시 실행 제한, 오래 가는 작업의 의존성, 결과의 증거 검사는 서로 다른 코드가 담당한다.

## 1. 짧은 위임이 한 번의 모델 호출보다 오래 가는 이유

1. [대화 루프](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/conversation_loop.py#L1757-L1789)가 API 재시도 루프를 실행한다. 결과에 따라 도구 실행 또는 최종 텍스트 처리를 고른다. 도구를 사용한 자식 하나가 여러 번 모델을 부를 수 있다.
2. [batch._run_gated와 _run_waved](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/batch.py#L210-L240)는 공통 프롬프트를 먼저 처리할 자식을 기다린 뒤 실행 자리를 얻는다. 선행 작업을 기다리는 자식이 자리를 선점하면 실제로 먼저 실행할 자식을 막을 수 있다.
3. [WaveGate](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/waves.py#L1-L21)는 `delegate_task` 호출 한 번에 속한 여러 결과 그룹이 공유한다. 목록 길이와 동시에 실행할 자식 수가 독립적이다. 대기 중인 인덱스 순으로 빈자리를 채우고 그룹별 반환 순서를 복원한다. 실행 시작 순서는 달라질 수 있다.
4. [비용 정산과 종료 처리](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/waves.py#L178-L252)를 보면 타임아웃 결과를 이미 반환한 자식도 스레드가 남아 있으면 자리를 유지한다. 나중에 발생한 비용은 누적액의 차이로 반영한다. `fail_fast`는 실패한 그룹의 대기 항목과 실행 중인 형제에 작용한다.
5. [대기 중 취소](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/batch.py#L318-L340)는 미래 작업의 취소 성공 여부로 시작 전 정리와 실행 중 정리를 구분한다.

**Meteg 적용** — 위임 두 건이 각각 자식 16개를 허용하면 상위 호출별 제한만으로 전역 16건을 증명할 수 없다. 작업자 수는 작업 배정기가, 실제 HTTP 요청 수는 모든 역할이 공유하는 모델 호출기가 관리한다. 부모는 자식을 기다리는 동안 모델 자리를 소비하지 않는다. 진행 중인 비용까지 미리 예약해야 여러 요청이 동시에 남은 잔액을 쓸 수 없다.

상류 테스트도 이 경계를 보여 준다.

- [9개 입력, 동시 2개, 결과 순서 복원](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/tests/agent/subagents/test_delegate_waves.py#L63-L103)
- [정지된 실행의 자리를 재사용하지 않는 경우](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/tests/agent/subagents/test_delegate_waves.py#L300-L336)
- [정산 경합 및 다른 그룹의 실행 보존](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/tests/agent/subagents/test_delegate_waves.py#L384-L435)

## 2. 긴 작업을 그래프로 저장하고 배정하는 경로

```text
root (목표와 공용 기록, 생성 직후 done)
 ├─ worker A ─┐
 └─ worker B ─┴─ verifier ── synthesizer
```

| 단계 | 실제 동작 | Meteg에서 정할 규칙 |
|---|---|---|
| 생성 | [create_swarm](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_swarm.py#L106-L162)이 한 쓰기 트랜잭션에서 그래프를 만들고 루트를 활성화한다. 커밋 후 `recompute_ready`를 실행한다. | 실행·작업·의존성·초기 이벤트를 함께 저장한다. 커밋 직후 죽어도 준비 상태를 다시 계산한다. |
| 중복 | [루트와 토폴로지 조회](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_swarm.py#L184-L206)에서 동일한 키로 돌아온 기존 루트의 작업 ID들을 복구한다. | 동일 명령 키의 입력도 대조한다. 내용이 다르면 충돌로 응답한다. |
| 의존성 | [작업 생성](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_swarm.py#L207-L257)에서 모든 작업자를 검증자의 부모로 넣고 검증자를 종합자의 부모로 넣는다. | 작업 간에는 검증한 산출물의 ID를 전달한다. 모든 하위 작업의 대화를 복제하지 않는다. |
| 배정 | [recompute_ready](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_db.py#L1982-L2037)는 부모 상태와 차단 사유를 읽는다. [claim_task](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_db.py#L2120-L2152)는 배정 직전 다시 확인하고 실행을 연다. | 준비 이벤트가 늦게 도착할 수 있다. 배정할 때 부모 제출물과 현재 버전을 다시 대조한다. |
| 만료 | [release_stale_claims](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_db.py#L2266-L2358)는 만료 시각과 로컬 프로세스의 시작 시각, 생존, 진행 신호를 확인한다. 쓰기 시점에 소유권을 재검사한다. | 만료된 시도의 쓰기 권한을 회수한다. 프로세스가 남아 있으면 해당 경로의 재배정을 보류한다. |
| 완료 | [complete_task](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_db.py#L2612-L2688)는 부모를 재확인하고 `expected_run_id`가 있으면 현재 실행과 대조한다. 실행 메타데이터와 완료 이벤트를 저장한 다음 후속 작업을 연다. | 제출에 항상 현재 `attempt_id`와 세대 번호를 요구한다. 사용자 승인은 별도 명령으로 처리한다. |

[상류 그래프 원자성 테스트](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/tests/hermes_cli/test_kanban_swarm.py#L52-L131)는 생성 중 실패 시 일부 카드만 노출되는 문제를 다룬다. [의존성 테스트](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/tests/hermes_cli/test_kanban_swarm.py#L214-L260)는 작업자와 검증자가 완료되어야 다음 카드가 열리는 순서를 확인한다.

## 3. 검증자가 실패를 보고했는데 종합자가 시작될 수 있는가

검증자 지시는 증거가 충분하면 `gate=pass`로 완료하고 부족하면 차단하라고 요구한다. [kanban_complete 도구](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/tools/kanban_tools.py#L760-L786)는 요약, 메타데이터 형식, 목표 모드와 실행 소유권 등을 다룬다. 이때 일반 로컬 카드의 `metadata.gate`가 다음 카드의 준비 여부를 결정하는지 시험했다.

[재현 절차](../../experiments/README.md)에서 `goal_mode=false`, `completion_contract=local-only`인 그래프를 매번 새로 만들었다. 모든 경우에 A와 B가 끝난 뒤 검증자가 열렸다. 테스트는 서로 모순된 입력을 의도적으로 주입했다.

| 검증자에게 수행한 호출 | 검증자 | 종합자 | 종합자 선점 |
|---|---|---|---|
| `complete_task`, 요약 FAIL, `gate=fail` | done | ready | 성공 |
| 실제 도구 핸들러 `_handle_complete`, 같은 입력 | done | ready | 성공 |
| `complete_task`, `gate=pass` | done | ready | 성공 |
| `block_task(kind="needs_input")` | blocked | todo | 불가 |

이 결과는 로컬 카드에서 소비자가 잘못된 완료를 보냈을 때의 동작을 보여 준다. 실제 모델의 지시 준수율은 측정하지 않았다. 별도 PR 계약을 켜고 `published_pr`을 생략한 실험에서는 완료가 거절되고 상태가 `running`으로 유지됐다.

**더 유용한 본보기는 [PR 수락 검사](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/hermes_cli/kanban_pr_acceptance.py#L138-L216)다.** 저장소에서 필수 검사와 발급 주체를 읽고 현재 head에 대한 결과를 수집한다. 목록이 비면 보류하고, 수집 후 head와 기준 브랜치가 여전히 같은지 확인한다. [테스트](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/tests/hermes_cli/test_kanban_pr_acceptance.py#L79-L136)는 증거와 완료의 실행 소유권을 함께 다룬다.

Meteg은 로컬 후보에서 같은 원칙을 적용한다. 정책이 정한 검사 목록, 후보 SHA, 입력 제출 집합, 현재 검사 시도, 발급 주체와 명시적 통과가 모두 맞아야 수락한다. 작업자의 요약과 사람이 누른 승인 버튼만으로 필수 검사를 생략할 수 없다.

## 4. 재시작했을 때 복원할 것

- [배정·결과 기록](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/background.py#L197-L254)은 배정, 완료 이벤트, 묶음 안에서 먼저 끝난 자식의 개별 결과를 따로 보존한다.
- [소유자가 사라진 위임 복구](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/background.py#L291-L313)는 저장해 둔 자식의 결과와 미확정 항목을 구별한다. [미전달 완료 복원](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/background.py#L402-L428)은 다른 세션이 과거 결과를 가져가지 않게 소유권 확인을 요구한다.
- [effect_fence.reconcile](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/effect_fence.py#L151-L181)은 실행 여부가 모호한 도구 호출을 인자와 발생 위치로 구분하고 외부 상태를 다시 읽는다. 동일 인자로 나중에 발생한 별개 작업까지 한 번의 승인으로 허용하지 않는다.
- [자식 worktree 경로](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/child_run.py#L544-L562)는 설정과 로컬 실행 조건에 따라 분리를 생략할 수 있다. [검사 기록](https://github.com/NousResearch/hermes-agent/blob/4f19896848cf7d09d934ec99c12f1c2e6c7de6ec/agent/subagents/receipts.py#L239-L258)은 마지막 편집보다 오래된 명령 결과를 구별한다.

**Meteg 결정** — 완료 이벤트는 여러 번 전달할 수 있고 각 시도의 결과는 한 번만 반영한다. 이미 실행됐을 수 있는 도구는 먼저 결과를 조회한다. 쓰기 격리 실패는 `blocked`로 올리고 통합 검사는 깨끗한 새 후보에서 다시 수행한다.
