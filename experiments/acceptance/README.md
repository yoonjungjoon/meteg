# 현재 후보만 수락하는 SQLite 실험

[전체 설계](../../ARCHITECTURE.md) · [수락 조건](contract.sql) · [검증 사례](cases.sql)

조정기가 최종 수락을 결정할 때 쓰는 데이터만 뽑아 만든 실행 가능한 설계 예시다. 로컬 SQLite 3.45.1에서 아래 명령을 실행해 **25개 조건 통과, 실행 r은 버전 8에서 한 번 수락**을 확인했다. SQLite의 `STRICT` 테이블을 사용한다.

```sh
# Meteg 루트에서 실행
cat experiments/acceptance/contract.sql experiments/acceptance/cases.sql | sqlite3 -bail -header :memory:
```

```text
passed_assertions
25
run_id|state|revision
r|accepted|8
```

`eligible` 뷰는 기준 SHA와 정책이 맞는 현재 후보에서 다음 항목을 확인한다.

1. 필수 제출 작업이 하나 이상 있고 모든 제출의 작업·시도·산출물 ID가 후보 입력과 양방향으로 일치한다.
2. 필수 검사 목록이 비어 있지 않다. 각 검사의 마지막 세대가 명시적으로 통과했고 발급 주체의 역할과 증거 참조가 유효하다. 작성자는 자체 검증할 수 없다.
3. `verifying` 단계에서만 갱신 대상이다. 마지막 조건부 UPDATE가 후보 ID·SHA·버전을 함께 비교한다.

`cases.sql`은 상태를 하나씩 바꿔 예상 결과를 `CHECK` 제약으로 검증한다. 예전 시도의 뒤늦은 보고, 최신 검사가 대기·오류·건너뜀인 경우, 새 입력과 예전 증거의 조합, 같은 SHA의 다른 후보, 중복 수락을 포함한다. 하나라도 어긋나면 `-bail`로 종료한다.

실험은 조정기가 인증한 입력과 변경 불가능한 후보·정책 ID를 전제로 한다. SQL 자체는 실제 Git 상태, 증거 파일·발급자 진위, 명령 중복 응답, 프로세스 종료를 확인하지 않는다. 두 번의 수락은 직렬로 실행한다. 동시 접속, 장애 복구, 이전 사람 승인 무효화와 이벤트 발행은 [제품 검증 계획](../../IMPLEMENTATION.md)에서 다룬다.
