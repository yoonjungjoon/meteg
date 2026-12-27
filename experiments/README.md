# 재현 실험 · 완료와 수락은 언제 달라질까

[아키텍처](../ARCHITECTURE.md) · [16+1 HTTP 실험](parallel-calls/ADMISSION.md) · [SQLite 수락 실험](acceptance/README.md)

[비교 보고서](../docs/sources/agent-harness-comparison.md) · [설계안](../docs/design/2026-12-27-agent-orchestration-design-v0.0.1.md)

아래 명령은 프로젝트 루트에서 실행한다. Linux에서 확인했으며 외부 모델 호출과 서비스 인증은 필요 없다. **첫 실험은 오프라인**이다. 나머지 세 실험은 GitHub와 패키지 저장소에서 공개 소스와 의존성을 받는다. 별도의 임시 폴더를 쓰며 폴더 안에서 실행한 변경은 종료 시 제거한다. 아래 숫자는 동작 확인용이며 제품 성능 측정치가 아니다.

## 1. 서로 다른 두 파일을 수정했는데 0이 사라진다

[merge_gate.py](merge_gate.py)는 임시 저장소에 실제 Git worktree 두 개를 만들고 동일한 기준 커밋에서 두 변경을 적용한다. 작업자 역할은 고정된 코드 변경으로 모의했다. 입력은 문자열 `"0"`, 공백, `"10.50"`이다. 공백만 제외하고 나머지를 보존해야 한다.

```sh
python3 experiments/merge_gate.py
```

Python 3.12.3과 Git 2.43.0에서 관측한 커밋 앞 12자리와 검사 종료 코드는 다음과 같다.

| 대상 | 후보 | 종료 코드 | 출력 |
|---|---|---:|---|
| 기준 | `225e10b8016b` | 0 | `["0", "10.50"]` |
| A · 파서에 Decimal 도입 | `a90d34367bf9` | 0 | `["0", "10.50"]` |
| B · 한 줄씩 출력 | `48819b2b568a` | 0 | `["0", "10.50"]` |
| A와 B의 첫 통합 | `7ff30bbd0f97` | 1 | `["10.50"]` |
| B만 수정 | `3742e5b11526` | 0 | `["0", "10.50"]` |
| A와 수정된 B의 통합 | `a418cc36e15c` | 0 | `["0", "10.50"]` |

B에서 `if value`는 문자열 `"0"`을 통과시키지만 A가 만든 `Decimal("0")`을 버린다. B를 `if value is not None`으로 바꾸면 둘 다 보존한다. 첫 통합에서 의도한 실패가 발생하고 재통합에서 다시 성공해야 **실험 스크립트 전체는 0으로 종료**한다. 이 검사는 0 보존 예시 하나만 다룬다.

## 2. OpenCode v2.6.7의 완료 알림

[opencode_completion.mjs](opencode_completion.mjs)는 [실제 전달 함수](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/session/subagent-completion.ts#L84-L124)를 불러온다. 수신함·수신 확인은 메모리에 기록하고, 셸 작업이 남은 상황은 입력값으로 제공한다. `bun test` 명령이나 SDK 전체를 실행하지 않는다. 내부 모듈 경로에 의존하는 버전 고정 실험이다.

- 6개 입력, 5개 알림, 10개 검증식 통과. 실행 중 상태 자체는 알림을 보내지 않았다.
- 응답이 끝났지만 셸이 남은 경우 `metadata.state=completed`, 본문 `state="running"`을 확인했다. 출력이 없어도 별도의 완료 알림이 생성됐다.
- Node.js 22.23.5와 npm 10.9.9에서 확인했다. 일부 간접 의존성은 상위 Node 버전을 요구하는 경고를 냈다. 아래처럼 서브셸 안에서 실행한다.

```sh
(
  set -eu
  tmp=$(mktemp -d)
  trap 'rm -rf -- "$tmp"' EXIT
  cp experiments/opencode_completion.mjs "$tmp/"
  cd "$tmp"
  npm install --ignore-scripts --no-audit --no-fund --no-save @opencode/core@2.6.7 effect@4.1.0
  env -i PATH="$PATH" HOME="$tmp" node opencode_completion.mjs
)
```

## 3. Hermes v1.1.1에서 검증 실패를 기록하는 두 방법

[hermes_gate.py](hermes_gate.py)는 임시 SQLite DB를 사례마다 새로 만든다. [공식 Swarm](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/hermes_cli/kanban_swarm.py#L184-L257)에서 A와 B를 배정하고 두 작업이 끝난 뒤 검증자에게 서로 다른 호출을 보냈다. `goal_mode`는 꺼져 있고 기본 계약은 `local-only`다.

| 검증자의 동작 | 검증자 | 종합자 | 실제 선점 |
|---|---|---|---|
| 완료 호출과 `gate=pass` | done | ready | 성공 |
| 완료 호출과 `gate=fail` | done | ready | 성공 |
| [작업자용 도구 핸들러](https://github.com/NousResearch/hermes-agent/blob/v1.1.1/tools/kanban_tools.py#L761-L786)로 실패 요약과 `gate=fail` 전달 | done | ready | 성공 |
| `block_task` 호출 | blocked | todo | 불가 |

다섯 번째 DB의 개별 작업에는 PR 완료 계약을 적용했다. `gate=pass`로 적어도 PR 주소가 누락되면 완료 요청은 거절됐고 작업은 `running`으로 남았다. GitHub API를 호출하기 전 단계만 검증했다. Python 3.14.2와 uv로 실행했다. 실험 환경의 SQLite 3.50.4에서는 Hermes가 저널 모드를 DELETE로 선택했다. 동시성 부하 실험은 수행하지 않았다.

```sh
(
  set -eu
  tmp=$(mktemp -d)
  trap 'rm -rf -- "$tmp"' EXIT
  git clone -q --filter=blob:none --sparse --branch v1.1.1 --depth 1 https://github.com/NousResearch/hermes-agent.git "$tmp/hermes"
  git -C "$tmp/hermes" sparse-checkout set agent approval cron gateway hermes_agent hermes_cli hermes_platform hermes_sdk hermes_secret_port persistence pm session_rules terminal_backends tools utils
  test "$(git -C "$tmp/hermes" rev-parse HEAD)" = 4f19896848cf7d09d934ec99c12f1c2e6c7de6ec
  uv venv --python 3.14 "$tmp/venv"
  uv pip install --python "$tmp/venv/bin/python" pyyaml ruamel-yaml rich python-dotenv packaging pydantic httpx requests platformdirs
  env -i PATH=/usr/bin:/bin HOME="$tmp" PYTHONPATH="$tmp/hermes" "$tmp/venv/bin/python" -B experiments/hermes_gate.py
)
```

## 4. Pi Durable v1.12.0에서 검토 작업을 실패시킨다

[pi_review.sh](pi_review.sh)는 [공식 45번 예제](https://github.com/earendil-works/pi/blob/v1.12.0/packages/durable/test/examples/45-review-on-yield.ts)를 실행한 뒤 복사본에서 검토 결과를 `failed`로 고정하고 첫 요청만 관찰한다. Node.js 22.23.5, npm 10.9.9, Git, Python 3, tar, GNU timeout을 사용했다. 예제의 모의 응답 제공자를 그대로 이용한다.

```sh
bash experiments/pi_review.sh
```

- 원본에서 첫 답변이 짧으면 `continue`가 반환되고, 두 번째 답변을 받은 뒤 입력 상태가 `done`이 됐다.
- 변형에서 요청은 검토 중 `placed`였다. 검토자가 실패하자 첫 답변 그대로 입력 상태가 `done`으로 바뀌었다. 재작업을 요청하지 않은 상황과 승인한 상황을 구분하려면 별도 판정이 필요하다.
- 이 결과는 실험용 Durable 패키지의 특정 훅에서 관찰한 것이다. 일반 Pi CLI나 다른 검토 확장 전체에 적용하지 않는다.

조사 과정에서는 [공식 예제 모음](https://github.com/earendil-works/pi/tree/v1.12.0/packages/durable/test/examples) 중 21·22·23·27·42·43·45번도 모의 실행해 모두 종료 코드 0을 확인했다. 제공한 스크립트는 핵심 차이를 재현하는 45번과 실패 변형만 실행한다.
