# Chimaera에서 배울 데스크톱·브라우저 동시 접속 설계

[공식 저장소](https://github.com/martinappberg/chimaera) · [v0.85.2](https://github.com/martinappberg/chimaera/tree/v0.85.2) · [6b263bbc16184a85d1a58e6a9485c22fb3bd24d4](https://github.com/martinappberg/chimaera/commit/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4) · 2026-12-18 커밋 기준

Rust 서버, Tauri 2 셸, Svelte 5와 TypeScript 웹 UI를 추적했다. [Cargo.toml](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/Cargo.toml#L14-L19)의 버전은 0.0.1이고 라이선스는 AGPL-3.0-only다. 분석 기준은 Git 태그다. 아래는 소스와 테스트 코드의 정적 분석이며 원 프로젝트의 빌드, 테스트 실행과 부하 시험은 수행하지 않았다.

**Meteg에서 가져올 핵심은 두 화면이 같은 실행을 관찰하되, 데이터마다 복구 방법을 다르게 두는 구조다.**
세션 목록은 최신 상태로 교체하고 대화 기록은 빠진 구간만 다시 읽는다. 터미널은 현재 화면을 복원한다. 이 구분은 [Meteg의 공용 UI 설계](../../UI.md)에서 React를 선택해도 유지된다.

## 1. 부팅과 종료의 경계

```mermaid
flowchart LR
    T["Tauri 셸"] --> E{"인증된 로컬 데몬이 있는가?"}
    E -->|재사용| D["실행 중인 데몬"]
    E -->|신규| A["chimaera-app --daemon"]
    A --> R["chimaera_server::run"]
    C["chimaera serve"] --> R
    R --> D
    D -->|같은 UI와 API| W["Tauri WebView"]
    D -->|같은 UI와 API| B["브라우저"]
```

1. [shell.rs](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/shell.rs#L1482-L1493)의 첫 플러그인은 재실행 시 기존 앱을 활성화한다. [초기 설정](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/shell.rs#L1712-L1732)은 첫 창을 열기 전에 데몬을 확보한다.
2. [데몬 탐색](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/daemon.rs#L201-L224)은 manifest의 PID 생존 여부와 토큰을 넣은 `GET /api/v1/health` 응답을 확인한다. [빌드 비교](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/daemon.rs#L69-L118)에서 다른 빌드라도 활성 세션이 있거나 개수를 모르면 기본적으로 기존 데몬에 붙고 `outdated`를 표시한다. 명시적 업데이트 경로는 따로 있다.
3. 새로 시작할 때 [현재 실행 파일에 --daemon을 붙여 실행](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/daemon.rs#L359-L400)한다. Unix에서는 별도 프로세스 그룹을 만들고 표준 입력을 닫으며 출력을 로그로 보낸다. 부모는 300ms 간격으로 최대 50회 탐색한다.
4. [앱 진입점](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/main.rs#L86-L92)이 Tauri 초기화 전에 분기한다. [헤드리스 모드](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/daemon.rs#L35-L63)와 [CLI serve](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera/src/main.rs#L452-L465) 모두 같은 Rust 서버 함수를 호출한다. 창을 전부 닫아도 데몬과 실행 세션이 계속된다.

**셸과 데몬은 중복 실행을 별도로 검사한다.** Tauri 플러그인이 있어도 CLI와 앱이 데몬을 동시에 시작할 수 있다.
[서버 시작 검사](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/lifecycle.rs#L31-L100)는 로컬에서 기존 manifest의 PID와 포트의 HTTP 응답으로 중복 기동을 거절한다. 검사와 등록 사이에 두 프로세스가 함께 진입할 수 있다. 별도 임대 파일은 Slurm 워크스페이스 작업에 적용된다.

**Meteg 제안** — 데몬이 시작될 때 상태 디렉터리 안의 파일을 OS 수준에서 잠그고 종료할 때 해제한다. 잠금 소유자만 DB 복구와 작업자 기동을 수행한다. 다른 실행자는 manifest 공개를 기다리고 인증된 상태 확인 후 연결한다.

데몬 자체가 내려가면 실행 중인 프로세스의 연속성도 끊긴다. [종료 절차](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/lifecycle.rs#L339-L349)는 세션 장부를 저장하고, [기동 절차](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/lifecycle.rs#L244-L254)는 복원 중임을 표시한다.
[이전 접속 정보 인계](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/lifecycle.rs#L1028-L1051)는 포트 재사용에 성공해야 같은 토큰을 유지한다. 실패하면 새 포트와 토큰을 발급한다.
Meteg는 재시작 시 진행 중이던 `attempt_id`와 실제 프로세스·작업 폴더를 대조한 뒤 재실행 여부를 정해야 한다. 화면을 다시 연결할 때는 작업을 새로 시작하지 않는다.

## 2. 앱과 브라우저가 한 서버에 접속하는 방법

- [웹 빌드](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/web-ui/package.json#L10-L22)는 [서버 내장 자산](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/assets.rs#L11-L22)으로 제공된다. 데스크톱도 [로컬 데몬 URL](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/shell/restore.rs#L236-L265)을 [WebviewUrl::External](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/shell/restore.rs#L314-L325)로 연다. 브라우저는 [서버가 출력하는 주소](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/lifecycle.rs#L129-L165)를 사용한다.
- 두 경로 모두 URL 조각의 `#token`을 사용한다. [웹 초기화](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/web-ui/src/lib/net/api.ts#L93-L131)는 토큰을 탭의 `sessionStorage`에 보관하고 주소 표시줄에서 조각을 제거한다. 이미 출력된 주소나 로그에는 비밀값이 남을 수 있다.
- [보호된 REST 경로](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/api/mod.rs#L30-L48)는 Bearer 헤더를 검사한다. [라우터](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/router.rs#L506-L535)는 WebSocket을 별도로 등록한다. [채팅](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1176-L1192)과 [터미널·목록](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1865-L1891)은 첫 텍스트 프레임에서 토큰을 받고 [5초 안에 인증](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L30-L32)해야 한다.
- [Tauri 권한 부여](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-app/src/shell.rs#L705-L732)는 WebView 레이블과 데몬 포트에 허용 명령을 묶는다. 브라우저에서도 쓸 작업 명령은 공용 서버 API에 둔다.

**Meteg 제안** — 루프백에서 유효 시간이 짧은 일회용 접속 코드를 클라이언트별 인증 정보로 교환하고 각 창의 권한을 독립적으로 회수한다. 접속 코드는 로그에서 제외한다. 변경 요청에는 [UI 보안 조건](../../UI.md)과 함께 요청 ID, 대상 버전, 승인 대상 커밋을 검사한다. 한 창의 승인 뒤 다른 창이 보낸 오래된 승인은 충돌로 돌려준다.

## 3. 세션 생성과 구독은 별개다

[POST /api/v1/sessions](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/api/sessions.rs#L574-L603)의 [실행 분기](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/api/sessions.rs#L1002-L1048)는 `kind=agent, ui=chat`이면 구조화된 드라이버를, 기본값 또는 `ui=term`이면 PTY 경로를 사용한다. 같은 세션에 두 번째 화면을 붙일 때는 해당 ID로 구독한다.

| 스트림 | 연결 시 전달 | 갱신과 복구 |
|---|---|---|
| `/ws/events` | [장부 복원 완료 후 첫 목록](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1318-L1326) | [250ms 간격 제한](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1249-L1258)과 [동일 내용 생략](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1848-L1863). [일시 알림](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1288-L1292)은 연결 이후부터 전달 |
| `/ws/chat/{id}` | [클라이언트의 last_seq](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/web-ui/src/lib/chat/chatWs.ts#L140-L177)에 대해 서버가 실제 재생 시작점과 최신 순번 회신 | [실시간 구독 후 저널 조회](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/lib.rs#L1912-L1933). 커서가 최신 순번보다 크면 0부터 다시 시작 |
| `/ws/sessions/{id}` | [ready 다음 이진 화면](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L350-L376), 이후 PTY 출력 바이트 | [출력 누락 시 다시 그리기](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L570-L582). 비활성 창은 전송을 멈췄다가 복귀 |

[목록 캐시](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/session_view.rs#L524-L570)는 같은 세대의 직렬화 결과를 여러 클라이언트가 공유한다. 캐시가 비면 빌드 잠금을 얻은 뒤 다시 확인해 두 창이 동시에 목록을 만드는 낭비를 줄인다.

### 채팅에서 누락과 중복을 막는 순서

1. [저널](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/journal.rs#L342-L382)은 요청 범위가 메모리 링 버퍼에 있으면 즉시 반환한다. 범위를 벗어나면 기록 중인 데이터를 파일에 반영하고 파일과 새 버퍼 내용을 합친다. 파일 보존 한도가 있다.
2. 구독과 재생이 겹쳐 43번이 양쪽에 있다면 [서버의 sent_seq 비교](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L948-L978)가 이미 보낸 43번을 건너뛴다. 느린 연결에서 `Lagged`가 발생하면 마지막으로 보낸 순번부터 다시 연결해 저널을 읽는다.
3. [배치 목표](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L843-L854)는 128건 또는 512KiB다. [분할 함수](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1152-L1173)는 큰 항목 하나라도 전진하도록 허용한다. 단일 메시지 크기 제한과 별개다.
4. 재접속 시 기준은 **클라이언트가 적용한 순번**이다. 서버가 43번까지 전송했어도 UI가 42번까지만 반영했다면 42를 보내 43번부터 복구한다.

### PTY 출력이 많아도 입력을 처리하는 방법

- [attach_inner](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-pty/src/session.rs#L652-L686)는 터미널 상태 잠금 안에서 출력·이벤트를 구독하고 화면을 그린다. 스냅샷과 구독 사이에 한 줄이 빠지는 경쟁을 막는다. 숨겨진 창은 처음에 렌더링을 생략한다.
- [입출력 분리](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L410-L460)로 출력 소켓이 막혀도 별도 읽기 태스크가 Ctrl-C 같은 이진 입력을 PTY로 전달한다. 크기 변경 같은 텍스트 제어는 용량 32인 채널로 전달한다. 입력 채널이 가득 차면 읽기 태스크도 기다린다.
- [출력 병합](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L53-L64)은 유휴 직후 첫 출력을 즉시 보내고 이어지는 출력은 8ms나 32KiB를 기준으로 모은다. [park와 unpark](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L639-L685)는 공용 링 버퍼의 짧은 차이를 따라잡거나 화면을 다시 그린다. 과거 출력 전체를 보존해야 하는 검사 로그는 별도로 저장해야 한다.
- [웹 재접속 정책](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/web-ui/src/lib/net/reconnect.ts#L11-L52)은 세션별로 500ms에서 10초까지 지수 백오프에 ±20% 무작위 지연을 더한다. 숨겨진 창의 세 번째 실패부터 60초를 기준으로 늦춘다. 목록 연결 회복이나 탭 활성화가 재시도를 앞당긴다.

## 4. 사용자가 중지를 눌렀을 때

| 의도 | 실제 경로 | 결과를 판정할 때 주의할 점 |
|---|---|---|
| 관찰 끝내기 | [웹 터미널 소켓 닫기](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/web-ui/src/lib/terminal/ws.ts#L293-L315) | 이 창의 구독을 해제한다. 실행 중인 프로세스는 유지된다. |
| 현재 턴 중지 | [UI interrupt](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/web-ui/src/lib/chat/ChatView.svelte#L1936-L1946) → [WS 명령 검증·전달](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1045-L1093) → [세션별 순서 잠금](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/lib.rs#L2034-L2066) | 두 창의 명령을 직렬화해도 같은 작업에 대한 중복 승인을 판정하려면 버전 검사가 추가로 필요하다. |
| 세션 종료 | [DELETE 처리](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/api/sessions.rs#L1523-L1555) → 채팅 드라이버 중지 또는 [PTY 자식 종료](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-pty/src/session.rs#L737-L782) | Unix PTY는 SIGHUP 후 여전히 살아 있으면 SIGKILL을 시도한다. HTTP 204 응답 시점에 모든 자식의 종료가 확인된다고 가정할 수 없다. |

Codex 드라이버는 [활성 목표를 먼저 일시 중지](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/codex.rs#L6795-L6813)한 뒤 [threadId와 turnId를 넣은 turn/interrupt](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/codex.rs#L6315-L6333)를 보낸다. 중지 직후 목표가 다음 턴을 자동 실행하는 상황을 방지한다.
[감시 타이머](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/codex.rs#L7317-L7339)는 종료 통지가 오지 않으면 내부 `TurnAborted`를 만든다. 자식 스레드가 독립적으로 계속 실행될 수 있다.

**Meteg 제안** — 조정기는 취소 요청을 기록하는 즉시 후속 작업 배정을 중지한다. 종료 신호 전송, 작업자와 자식의 종료 확인, 작업 폴더 쓰기 권한 회수를 구분한다. 시간 초과 시 미확인 상태를 표시하고 해당 폴더를 다른 작업자에게 넘기지 않는다. 뒤늦은 성공 보고는 이전 실행 시도의 이력으로만 기록한다.

## 5. 원본 테스트의 범위와 Meteg 검증 계획

| 원본 테스트가 검증하는 동작 | Meteg에 추가할 재현 조건과 합격 기준 |
|---|---|
| [포트의 HTTP 응답과 무응답 구별](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/lifecycle.rs#L1413-L1450) | CLI와 Tauri를 빈 상태 디렉터리에서 동시에 시작한다. 데몬 PID, 장부 복구 횟수, 최초 작업자 수가 각각 하나여야 한다. |
| [인증 후 목록 변경 전달](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/tests/ws.rs#L930-L1034), [잘못된 토큰 거절](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/tests/ws.rs#L1091-L1120) | 앱과 브라우저에서 같은 버전으로 동시에 승인한다. 상태 전이는 한 번만 기록되고 두 화면이 같은 결과에 도달해야 한다. |
| [링 버퍼와 파일 재생](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/journal.rs#L1319-L1364), [배치 분할](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/ws.rs#L1942-L1958) | 42번을 적용한 브라우저를 끊고 버퍼를 넘긴 뒤 재연결한다. 재생 중 새 이벤트를 발행해도 43번부터 빈틈과 중복 없이 적용돼야 한다. |
| [숨긴 PTY 복귀](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/tests/ws.rs#L131-L261), [짧은 출력 재생](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-server/src/tests/ws.rs#L262-L370) | 두 창에서 출력이 많은 PTY를 열고 한 창의 읽기를 지연한다. 다른 창에서 입력과 취소가 처리되고 느린 창의 큐는 정해진 상한을 지켜야 한다. |
| [Codex 중단 타이머와 실제 종료 통지](https://github.com/martinappberg/chimaera/blob/6b263bbc16184a85d1a58e6a9485c22fb3bd24d4/crates/chimaera-agent/src/codex.rs#L10547-L10636) | 부모 종료 후 자식이 계속 파일을 쓰는 가짜 작업자를 사용한다. 자식 종료를 확인할 때까지 같은 작업 폴더에서 다음 실행이 시작되면 안 된다. |

## 6. Meteg에 적용할 순서

1. **독립 데몬과 화면 공유** — Rust 데몬이 React 빌드와 API를 제공한다. Tauri는 창 관리와 알림을 맡는다. 사용자는 브라우저만으로도 작업을 만들고 취소할 수 있다.
2. **이력과 터미널 분리** — 화면당 SSE 하나에 여러 작업의 상태·검사 결과를 싣고 HTTP로 명령한다. DB 트랜잭션에 상태 변경과 이벤트를 함께 기록한다. 복구 범위를 넘기면 최신 스냅샷과 동일 시점의 커서를 함께 반환한다. 대화형 PTY만 별도 WebSocket을 쓰며 입력과 크기 변경은 한 창에만 허용한다.
3. **16개 실제 호출 검증** — 같은 16개 작업을 두 창에서 보더라도 작업자는 복제되지 않아야 한다. 모델 요청 시작부터 응답 스트림 종료까지의 구간을 요청 ID별로 계측해 동시 진행 수를 계산한다. 원본의 소켓 수나 세션 수로는 모델 요청 16건의 중첩을 입증할 수 없다. [호출 측정 실험](../../experiments/parallel-calls/README.md)을 참고한다.
