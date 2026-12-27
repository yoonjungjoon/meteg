#!/usr/bin/env bash
# Linux, Node.js 22.23.5, npm 10.9.9, Git, tar, Python 3에서 확인했습니다.
# 임시 작업 디렉터리에 공개 소스를 내려받고 모의 모델만 사용합니다.
set -euo pipefail

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
git clone --quiet --depth=1 --branch v1.12.0 https://github.com/earendil-works/pi.git "$work/pi"
cd "$work/pi"
test "$(git rev-parse HEAD)" = 145f6b3a1f9239e82e587ad60a17290227ae1b55
npm ci --ignore-scripts --workspace packages/durable --omit=dev --no-fund --no-audit
# pi-ai는 빌드된 모듈을 사용하므로 동일 버전의 배포본에서 dist만 가져옵니다.
archive="$(npm pack @earendil-works/pi-ai@1.12.0 --quiet --ignore-scripts | tail -1)"
tar -xzf "$archive" --strip-components=1 -C packages/ai package/dist
cd packages/durable

# 원본은 보존하고 복사본에서 검토 작업의 결과만 실패로 바꿉니다.
# 두 번째 검토 대기와 별도 시나리오를 제거해 첫 제출 결과만 관찰합니다.
python3 - <<'PY'
from pathlib import Path
src = Path("test/examples/45-review-on-yield.ts").read_text()
start = src.index("const decision: YieldDecision")
end = src.index("}), ctx);", start) + len("}), ctx);")
src = src[:start] + """console.log("reviewer failed");
            await runtime.commit(() => ({
                status: "terminal",
                outcome: { status: "failed", error: { message: "reviewer unavailable" } }
            }), ctx);""" + src[end:]
src = src[:src.index("release();\nawait reviewing();")]
src += """release();
console.log("input after reviewer failed:", (await first.wait(context)).status);
console.log(await transcript());
await harness.close(context);
"""
Path("test/examples/check-review-failure.ts").write_text(src)
PY
for name in 45-review-on-yield check-review-failure; do
  echo "=== $name ==="
  env -i PATH="$PATH" HOME="$work" TMPDIR="$work" timeout 30 node \
    --conditions=source --experimental-strip-types "test/examples/$name.ts" | tee "$work/$name.log"
done
grep -q 'input after reviewer failed: done' "$work/check-review-failure.log"
echo "검토 작업이 실패해도 원래 제출이 done으로 끝나는 현상을 확인했습니다."
