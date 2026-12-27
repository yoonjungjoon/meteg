# Meteg

Meteg은 여러 코딩 에이전트에 작업을 나누고, 각 작업의 근거를 추적해 통합 결과를 검증하는 개인용 하네스입니다. 하나의 Rust 데몬이 실행을 관리하고, 브라우저와 데스크톱 앱에서 같은 실행을 보며 제어하는 것이 목표입니다.

## 현재 동작하는 기능

**M2 · Linux에서 로컬 HTTP 요청 16건을 동시에 전송할 수 있습니다.** 로컬 Git 저장소의 기준 커밋과 작업 계획을 SQLite에 기록합니다. 같은 요청을 다시 보내도 실행은 하나만 만들어집니다. 작업자가 중단되면 임대를 회수하고, 이전 작업자가 뒤늦게 보낸 결과는 거부합니다.

| 확인하고 싶은 내용 | 실행할 대상 |
|---|---|
| 실행 생성, 선점, 취소, 재시작 복구 | [Rust 데몬과 M1 예제](IMPLEMENTATION.md#m1-실행과-검증) |
| 16개 응답이 열린 동안 17번째 요청의 대기와 진입 | [제품 브로커의 16+1 예제](apps/metegd/examples/m2.rs) · [모의 공급자 통합 시험](crates/inference/tests/mock_provider.rs) |
| 호출 진행 상황과 병목 6가지 | [예시 데이터를 재생하는 웹 프로토타입](apps/web/README.md) |

현재 HTTP 전송은 로컬 모의 서버에서 검증합니다. 웹과 Tauri는 M3에서 같은 데몬에 연결하고, 실제 모델 공급자는 M4에서 연동합니다. [단계별 구현 계획](IMPLEMENTATION.md)에서 각 단계의 통과 기준을 확인할 수 있습니다.

## 빠른 시작

Linux에서 Git과 [mise](https://mise.jdx.dev/)를 준비하고 저장소 루트에서 실행합니다. 처음 실행할 때는 [도구 설정](mise.toml)을 확인한 뒤 신뢰를 승인하세요. 예제에는 모델 API 키나 GitHub 계정이 필요하지 않습니다.

```sh
mise trust
mise install
mise exec -- cargo run --locked -p metegd --example m2
```

[M2 예제](apps/metegd/examples/m2.rs)는 임시 Git 저장소와 SQLite DB, 로컬 HTTP 서버를 사용합니다. 16건이 첫 토큰을 받은 뒤 응답을 열어 둡니다. 첫 작업을 취소하면 브로커가 본문을 폐기하고 종료를 기록한 뒤 17번째 요청을 보냅니다.

```text
Loopback HTTP with 16 sending, 16 streaming, 1 queued
Cancelled task 1 and admitted request 17, 16 streaming, 0 queued
Peak HTTP overlap 16, 16 completed, 1 interrupted, 16 permits free
```

저장과 선점만 확인하려면 `mise exec -- cargo run --locked -p metegd --example m1`을 실행하세요. [M2 실행과 검증](IMPLEMENTATION.md#m2-실행과-검증)에 한도, 비용, 실패 복구 시험을 정리했습니다.

### 데몬 실행

첫 번째 터미널에서 데몬을 시작합니다.

```sh
mise exec -- cargo run --locked -p metegd -- serve
```

준비 완료 메시지가 나오면 두 번째 터미널에서 소유자와 기동 세대를 확인합니다.

```sh
mise exec -- cargo run --locked -p metegd -- status
```

같은 상태 디렉터리에서 다시 `serve`를 실행하면 기존 데몬의 정보가 반환됩니다. 첫 터미널에서 Ctrl+C로 종료합니다. 기본 상태 경로는 `$XDG_STATE_HOME/meteg`이며, 환경 변수가 없으면 `$HOME/.local/state/meteg`입니다. 상태 파일과 산출물은 저장소 밖에 보관하세요.

기본 기동은 외부로 요청을 보내지 않습니다. 모의 서버가 따로 있으면 `serve --mock-url http://127.0.0.1:8080/model --target 8`처럼 설정할 수 있습니다. Unix 소켓은 기동 정보 확인에 사용합니다. 현재 생성·취소와 전송은 위의 독립 예제에서 시험하세요.

### 웹 프로토타입

```sh
cd apps/web
mise exec node@22.23.5 -- npm ci
mise exec node@22.23.5 -- npm run dev
```

터미널에 표시되는 로컬 주소를 열어 시뮬레이션을 재생합니다. [웹 실행 안내](apps/web/README.md)에 오프라인 빌드와 브라우저 테스트 방법이 있습니다.

## 개발과 검증

저장소 루트에서 빠른 백엔드 검사를 실행합니다.

```sh
mise run quality
```

[GitHub Actions](.github/workflows/backend-quality.yml)와 같은 검사를 로컬에서 실행하려면 [CI 도구](mise.ci.toml)도 설치합니다. 의존성 보안 감사, 출처 검사, 라이선스 목록과 커버리지 보고가 추가됩니다.

```sh
mise -E ci install
mise -E ci run quality-ci
```

### 선택 사항 · Codex에서 UI 검사하기

[Impeccable](https://github.com/pbakaus/impeccable)은 로컬에 별도로 설치합니다. 저장소 루트에서 설치 명령을 실행하고 Codex의 프로젝트 범위를 선택합니다.

```sh
mise exec node@22.23.5 -- npx impeccable install
.agents/skills/impeccable/scripts/impeccable doctor --json
```

[프로젝트 훅](.codex/hooks.json)의 명령을 검토한 뒤 Codex의 `/hooks`에서 승인할 수 있습니다. Impeccable이 설치되어 있지 않으면 해당 UI 검사를 건너뜁니다. 백엔드 검사는 [Doneguard 설정](.doneguard.conf)을 따릅니다.

## 설계와 연구 자료

| 주제 | 문서 |
|---|---|
| 제품과 화면 | [제품 정의](PRODUCT.md) · [디자인 시스템](DESIGN.md) · [UI 기술 선택](UI.md) |
| 실행 구조 | [전체 아키텍처](ARCHITECTURE.md) · [상세 설계](docs/design/2026-12-27-architecture-design-v0.0.1.md) · [작업 분배와 검증](docs/design/2026-12-27-agent-orchestration-design-v0.0.1.md) |
| 데이터와 인터페이스 | [데이터베이스](docs/design/2026-12-27-database-schema-design-v0.0.1.md) · [API](docs/design/2026-12-27-api-design-v0.0.1.md) · [UI/UX](docs/design/2026-12-27-ui-ux-design-v0.0.1.md) |
| 하네스 비교 | [OpenCode, Hermes, Pi 분석](docs/sources/agent-harness-comparison.md) · [재현 실험](experiments/README.md) · [SQLite 수락 조건](experiments/acceptance/README.md) |
| 참고 프로젝트 | [Chimaera](docs/sources/chimaera.md) · [Agent of Empires](docs/sources/agent-of-empires.md) · [Hermes Agent](docs/sources/hermes.md) · [Nexus AI Gateway](docs/sources/nexus.md) |

## 라이선스

Meteg에서 작성한 코드와 문서는 [Apache License 2.0](LICENSE)으로 배포합니다. 외부 의존성, 인용 자료와 별도 설치 도구에는 각각의 라이선스가 적용됩니다.
