# Meteg의 데스크톱·브라우저 공용 UI

[전체 아키텍처](ARCHITECTURE.md) · [구현 계획](IMPLEMENTATION.md) · [디자인 시스템](DESIGN.md) · [UI/UX 상세 설계](docs/design/2026-12-27-ui-ux-design-v0.0.1.md)

**추천 조합은 Rust(Axum + Tokio) 서버 한 개, TypeScript + React + Vite 화면 한 개, Tauri 2 데스크톱 앱이다.** 브라우저와 앱을 동시에 열어 같은 작업을 조회하고 승인·취소할 수 있어야 한다. 이 요구에서 가장 중요한 선택은 작업을 계속 실행할 주체다. 백엔드는 Rust로 고정하고 Tauri는 창·트레이·알림을 담당한다.

[동시 접속 실험과 재현 방법](experiments/ui-sharing/README.md) · [작업 분배와 수락 설계](docs/design/2026-12-27-agent-orchestration-design-v0.0.1.md) · [하네스 비교](docs/sources/agent-harness-comparison.md)

## 1. 같은 화면과 같은 작업을 모두 공유한다

```mermaid
flowchart LR
    UI["React + TypeScript 공용 빌드"] -.-> B["일반 브라우저"]
    UI -.-> T["Tauri 2 데스크톱 창"]
    B <-->|HTTP와 SSE| S["metegd · Rust / Axum"]
    T <-->|HTTP와 SSE| S
    S --> D[("SQLite · 작업, 시도, 승인, 이벤트")]
    S --> W["에이전트 프로세스와 worktree"]
    S --> V["검사와 통합 후보 판정"]
```

예를 들어 브라우저로 작업 A를 승인하면 데스크톱의 작업 A도 승인 상태로 바뀐다. 그때 데스크톱에서 보고 있던 작업 B의 diff와 스크롤 위치는 유지한다.

- **공유하는 것**은 Rust가 기록하는 작업·실행 상태, 변경 후보, 로그, 검사 결과, 승인과 비용이다.
- **화면마다 다른 것**은 선택한 탭, 접힌 패널, 스크롤, 검색어, 입력 중인 초안이다. 화면 전체를 서로 복제하면 동시에 사용하기 어렵다.
- **데스크톱 전용 기능**은 트레이, 전역 단축키, OS 알림, 로컬 창 관리다. 브라우저에서도 작업 생성·상태 조회·승인·취소가 모두 가능해야 한다.

### 첫 버전의 연결 방식

같은 컴퓨터에서 쓴다고 가정한다. Rust 서비스가 `127.0.0.1`에만 바인딩하고 Vite가 빌드한 화면과 `/api`를 같은 출처에서 제공한다. 브라우저와 Tauri 창이 인증을 거쳐 그 주소를 연다. [Tauri의 WebviewUrl::External](https://docs.rs/tauri/latest/tauri/enum.WebviewUrl.html#variant.External)은 HTTP 및 HTTPS 주소를 지원한다. 두 클라이언트가 같은 배포본을 읽으므로 UI 버전 차이와 API 중복을 줄일 수 있다.

**앱을 종료해도 Rust 서비스는 독립적으로 실행**한다. 서비스가 사용자별로 한 번만 시작되도록 하고 앱은 이미 실행 중인 인스턴스를 찾는다. 앱 종료와 서비스 종료를 구분한다. [Tauri 셸 플러그인](https://docs.rs/tauri-plugin-shell/latest/tauri_plugin_shell/fn.init.html)이 관리하는 자식 프로세스는 앱 종료 시 정리되므로, [sidecar 패키징](https://v2.tauri.app/develop/sidecar/)만으로 상주 실행을 보장할 수 없다. Ubuntu라면 사용자 단위 서비스로 관리하는 방식이 적합하다.

**권한은 별도로 설계한다.** 로컬 주소를 안다는 이유로 에이전트 실행이나 파일 접근을 허용하지 않는다. 실제 서비스에서는 클라이언트별 인증, Host·Origin 검사, 쿠키 기반 변경 요청의 CSRF 보호와 명령별 권한 확인이 필요하다. 데스크톱이 임의의 페이지로 이동하지 않도록 허용 출처를 제한하고, HTTP로 불러온 UI에 셸·파일 권한을 주지 않는다. [Tauri의 권한 모델](https://v2.tauri.app/security/capabilities/)과 [localhost 사용 주의사항](https://v2.tauri.app/plugin/localhost/), [OWASP의 CSRF 방어 지침](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html)을 참고한다.

폴더 선택 등 네이티브 권한이 늘어나면 신뢰하는 로컬 앱 번들에서만 해당 기능을 노출하고 공용 UI는 같은 소스로 빌드한다. 외부 컴퓨터에서도 쓰려면 인증·TLS가 있는 별도 접속 경로를 설계한다. 현재안은 인터넷 공개를 가정하지 않는다.

## 2. UI 언어는 TypeScript를 권한다

| 후보 | Meteg에서 얻는 점 | 부담과 선택 조건 |
|---|---|---|
| **TypeScript + React** | 작업 그래프, 긴 로그, 터미널, 분할 diff를 이미 있는 웹 패키지로 조립한다. 동일 빌드로 두 화면을 검증했다. | Rust와의 데이터 형식을 맞춰야 한다. 고빈도 출력은 작업별로 구독하고 화면 갱신을 묶는다. |
| TypeScript + Svelte | [Svelte Flow](https://svelteflow.dev/)와 가상 목록을 사용할 수 있다. 상태와 화면을 간결하게 작성하는 대안이다. | Svelte에 더 익숙하면 선택해도 좋다. xterm과 CodeMirror는 두 선택 모두 연결할 수 있다. |
| Rust + [Leptos](https://github.com/leptos-rs/leptos) 또는 [Dioxus](https://github.com/DioxusLabs/dioxus) | 웹과 Rust의 타입·로직을 공유하고 UI 언어까지 통일할 수 있다. | 웹 편집기와 터미널을 연결할 때 JS 연동 코드를 관리한다. 데스크톱과 웹 렌더링 경로도 점검해야 한다. |
| Rust 네이티브 + 웹용 WASM | 그래픽, 입력, 편집기 렌더링을 깊게 통제할 수 있다. | 고유한 편집기 경험이 제품의 중심이 되고 웹의 DOM 도구를 포기할 만큼 이득이 있을 때 검토한다. |

React를 고른 근거는 구현 비용과 이번의 호환성 확인이다. 프레임워크 성능 순위를 측정하지 않았다. 작업 분배·검증에 필요한 것은 아래 구성이다.

| 기능 | 우선 선택 | 설계 포인트 |
|---|---|---|
| 작업 의존 관계 | [React Flow](https://github.com/xyflow/xyflow) | Rust가 결정한 의존성과 상태를 표시한다. 그래프 편집도 서버가 유효성을 다시 검사한다. |
| 긴 로그 | [TanStack Virtual](https://tanstack.com/virtual/latest/docs/introduction) | 보이는 행만 그리고 이전 구간은 서버에서 가져온다. |
| 변경 비교 | [CodeMirror Merge](https://github.com/codemirror/merge) | 통합 후보 SHA를 고정하고 파일을 선택할 때 로드한다. 검토 화면은 읽기 전용으로 구성한다. |
| 대화형 터미널 | [xterm.js](https://xtermjs.org/) | 일반 로그와 분리한다. 실제 PTY는 Rust가 관리하고 [입출력 흐름](https://xtermjs.org/docs/guides/flowcontrol/)을 제어한다. |
| Rust와 UI의 데이터 계약 | [ts-rs](https://docs.rs/ts-rs/latest/ts_rs/) + Serde | Rust 구조체에서 TypeScript 타입을 생성한다. 실제 입력 검증은 서버에서 수행한다. 큰 정수 ID는 문자열로 전송한다. |

[CodexMonitor의 구조](https://github.com/Dimillian/CodexMonitor/blob/main/AGENTS.md)는 동일한 문제에 대한 좋은 참고 사례다. React·Vite 프런트엔드와 Rust 공통 로직을 두고 Tauri 앱과 데몬을 연결한다. Meteg에서는 동시에 두 화면을 쓴다는 요구에 맞춰 데몬 한 곳에서만 상태를 변경한다.

## 3. Tauri 외에는 무엇이 있을까

| 선택지 | UI와 엔진 | 선택할 이유와 제약 |
|---|---|---|
| **[Tauri 2](https://v2.tauri.app/concept/process-model/)** | TS 웹 UI + Rust 호스트. Linux WebKitGTK, Windows WebView2, macOS WKWebView | OS 통합과 데스크톱 배포가 필요할 때 1순위. OS별 렌더링과 입력기 차이를 검사해야 한다. |
| **[설치형 웹 앱(PWA)](https://developer.mozilla.org/en-US/docs/Web/Progressive_web_apps/Guides/Making_PWAs_installable)** | 같은 웹 UI를 지원 브라우저에서 별도 앱 창으로 설치 | 별도 창과 아이콘으로 충분하면 가장 단순하다. Rust 서비스 설치·시작과 OS 수준 기능은 따로 해결한다. |
| [Electron](https://www.electronjs.org/docs/latest/tutorial/process-model) | Chromium을 함께 배포하고 Node 메인 프로세스가 창 관리 | Rust 서버를 그대로 사용할 수 있다. 엔진 버전을 통일할 가치가 앱 용량과 추가 런타임 관리 비용보다 클 때 선택한다. |
| [Tauri 3 + CEF](https://v3.tauri.app/develop/cef/) | Rust 호스트 + 번들 Chromium | Node 호스트 없이 Chromium을 쓰는 경로다. 조사 시점에 **알파**이며 Tauri 2 기능이 아니다. 배포 용량과 엔진 업데이트 부담도 생긴다. |
| [Wry + Tao](https://v2.tauri.app/concept/architecture/) | Tauri가 사용하는 저수준 WebView·창 라이브러리 | 자체 창과 이벤트 루프가 필요할 때 적합하다. IPC·배포 편의를 더 직접 구현하며 Linux에서 같은 WebKit 계열을 쓴다. |
| [Dioxus Desktop](https://dioxuslabs.com/learn/0.7/guides/platforms/desktop/) | Rust RSX + 기본 Wry WebView | UI까지 Rust로 작성하고 싶을 때 유효하다. 시스템 WebView의 차이는 그대로 남는다. |
| [Rune](https://github.com/anomalyco/rune) / [GPUI](https://github.com/zed-industries/gpui) | Rust GPU 렌더링 + 웹 실행 경로 | 네이티브 IDE 지향일 때 후보로 남긴다. Rune은 프리릴리스, GPUI는 1.0 이전이며 웹 그래픽과 입력 호환성을 별도 검증해야 한다. |

특히 [OpenCode v2.6.7 데스크톱](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/desktop/README.md)은 Rune으로 네이티브 화면을 만들고 브라우저에서는 WASM·WebGPU를 사용한다. 코드 뷰, 세션 뷰, 터미널을 Rust 구성 요소로 관리한다. Meteg에서 같은 수준의 편집 환경 자체를 개발하려는 경우에 참고할 만하다.

**선택을 바꿀 조건**은 명확하다. OS 통합이 없어도 된다면 PWA부터 제공한다. 실제 패키지에서 한글 입력기, 터미널, diff 문제가 반복되고 Chromium에서는 재현되지 않는다면 Electron이나 Tauri의 CEF 경로를 다시 평가한다. 두 경우 모두 Rust 서비스와 TypeScript 화면을 유지할 수 있다.

## 4. 두 화면을 동시에 사용해도 한 번만 처리하는 방식

| 동작 | 통신 방식 | 서버의 책임 |
|---|---|---|
| 최초 진입·재접속 | HTTP로 현재 상태와 이벤트 커서 조회 | 같은 기준에서 상태와 커서를 읽는다. |
| 생성·취소·승인 | HTTP POST | 요청 ID, 대상, 예상 버전, 권한을 검사하고 중복을 차단한다. |
| 작업 상태·검사 결과·로그 변경 | [Axum SSE](https://docs.rs/axum/latest/axum/response/sse/) | 화면별로 하나의 스트림에 여러 작업을 실어 보내고 [이벤트 ID](https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events/Using_server-sent_events)를 부여한다. |
| 실제 대화형 PTY | [Axum WebSocket](https://docs.rs/axum/latest/axum/extract/ws/) | 여러 화면이 볼 수 있어도 입력 권한은 한 번에 한 화면에만 부여한다. [인증·출처·메시지 권한](https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html)을 확인한다. |
| OS 메뉴·창·알림 | Tauri 전용 어댑터 | 공용 화면에서 직접 Tauri 호출을 흩어 쓰지 않는다. |

승인 경쟁을 예로 들면 두 화면이 후보 C의 버전 7을 본 상태에서 요청을 보낸다.

1. Rust가 요청자, 후보 SHA, 정책과 `expected_revision=7`을 확인한다. [SQLite 트랜잭션](https://www.sqlite.org/lang_transaction.html) 안에서 조건에 맞는 한 행만 버전 8로 바꾸고 승인 기록과 상태 변경 이벤트를 함께 저장한다.
2. 커밋한 뒤 두 화면에 이벤트를 보낸다. 별개의 요청이 이전 버전 7로 도착하면 `409 Conflict`와 최신 상태를 돌려준다. 네트워크 오류로 같은 요청 ID와 같은 내용을 재전송한 경우에는 저장한 최초 응답을 반환한다.
3. 중간에 한 화면이 끊기면 마지막 커서 이후의 기록을 재생하고, 보존 범위를 벗어나면 현재 상태를 다시 읽는다. 승인 이후 후보 SHA가 바뀌면 이전 승인은 만료한다.
4. 작업자의 실행 종료 및 사람의 승인과 통합 결과의 최종 수락은 각각 기록한다. 모든 필수 검사가 현재 후보를 통과했는지는 Rust가 판정한다.

## 5. 이번에 확인한 범위

Ubuntu 24.04의 WebKitGTK 2.52.6 창과 Chrome 159에서 같은 Rust 서버와 Vite 빌드를 사용했다. [실험 소스와 관측값](experiments/ui-sharing/README.md)을 남겼다.

- 두 화면이 동시에 구독한 상태에서 각각 먼저 승인해 봤다. 상대 화면에도 승인 상태가 전달됐고, 낡은 요청은 거절됐다. 한쪽 창을 닫고 브라우저를 새로고침해도 실행 중인 서버의 상태가 복원됐다.
- 별도 HTTP 클라이언트 두 개로 동시에 승인한 실험 10회에서 매회 성공 한 건과 충돌 한 건을 확인했다.
- 양쪽에서 1만 행 중 마지막 행까지 이동했고 관측 시 DOM에는 16행이 있었다. 그래프 노드 4개·연결 4개, 코드 편집기 2개·변경 구간 1개, xterm의 한글 출력 버퍼를 확인했다. 실시간 처리량 벤치마크는 아니다.
- 이 실험은 메모리 상태와 [Tokio watch](https://docs.rs/tokio/latest/tokio/sync/watch/)의 최신 값 전달을 사용한다. 이벤트 전체 재생, SQLite 영속성, 인증, 실제 에이전트·PTY는 구현 범위에 포함하지 않았다.
- 초기 실험은 WebKitGTK 창을 사용했다. 이어서 [M3 공용 UI](IMPLEMENTATION.md#m3-실행과-검증)에서 [Tauri 2 셸](apps/desktop/src-tauri/src/main.rs)을 빌드하고 실제 데몬의 인증·SQLite·HTTP·SSE에 연결했다. Linux Xvfb에서 Chrome의 실행 생성, Tauri의 작업 취소와 재접속, 두 창의 승인 경합을 확인했다. 브라우저 자동 시험에서 조합 이벤트를 재현했으며 실제 한글 입력기, Wayland, Windows·macOS와 설치 패키지는 추가 확인 대상이다.

검토 기준일은 2026-12-27이다. Tauri 3 상태와 프리릴리스 라이브러리는 도입 시 다시 확인한다.
