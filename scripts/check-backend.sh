#!/usr/bin/env bash
# Meteg backend checks. Run from any directory, without Git or a model API key.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-local}" in
  local|--ci) mode="${1:-local}" ;;
  *) echo 'Usage: bash scripts/check-backend.sh [--ci]' >&2; exit 2 ;;
esac
for tool in cargo git python3; do
  command -v "$tool" >/dev/null || { echo "Missing tool $tool" >&2; exit 1; }
done

# Architecture design v0.0.1, section 1.2. Check normal and build edges.
# Select only backend packages so Tauri does not require WebKit on CI.
backend_packages() {
  python3 - <<'PY'
import json, pathlib, subprocess, sys
root = pathlib.Path.cwd()
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"]))
core, runtime = "crates/core", "crates/runtime"
edges = {core: set(), runtime: {core}}
for leaf in ("store", "runner", "inference", "api"):
    edges["crates/" + leaf] = {core, runtime}
edges["apps/metegd"] = set(edges)
edges["apps/desktop/src-tauri"] = set()
packages = {pathlib.Path(p["manifest_path"]).parent.relative_to(root).as_posix(): p
            for p in meta["packages"] if p["id"] in meta["workspace_members"]}
# The desktop has its own GTK/WebKit lockfile. Inspect its dependency edges
# without requiring the Linux SDK for a headless backend check.
desktop = "apps/desktop/src-tauri"
if desktop not in packages:
    shell = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1", "--no-deps",
        "--manifest-path", desktop + "/Cargo.toml"]))
    packages[desktop], = shell["packages"]
errors, selected = [], []
for src, pkg in packages.items():
    if src not in edges:
        errors.append(f"Unclassified workspace member {src}. Review the dependency policy.")
        continue
    if src != "apps/desktop/src-tauri":
        selected.append(pkg["name"])
    for d in pkg["dependencies"]:
        if d["kind"] == "dev":
            continue
        if d.get("path"):
            dest = pathlib.Path(d["path"]).resolve()
            if dest.is_relative_to(root) and dest.relative_to(root).as_posix() not in edges[src]:
                errors.append(f"Disallowed dependency {src} -> {dest.relative_to(root)}")
        elif d["name"] in {p["name"] for p in packages.values()}:
            errors.append(f"Non-local workspace dependency {src} -> {d['name']}")
if not selected:
    errors.append("No backend package in root workspace")
if errors:
    sys.exit("\n".join(errors))
print("\n".join(sorted(selected)))
PY
}

check_rust() (
  cd "$1"
  shift
  echo "Checking Rust in $PWD"
  [[ -f Cargo.lock ]] || { echo "Missing $PWD/Cargo.lock" >&2; exit 1; }
  cargo fmt "$@" -- --check
  cargo clippy --locked --all-targets "$@" -- -D warnings
  cargo test --locked "$@"
  if [[ $mode == --ci ]]; then
    cargo audit
    cargo deny --locked check bans sources
    cargo deny --locked list
    cargo llvm-cov --locked --summary-only "$@"
  fi
)

if [[ -f Cargo.toml ]]; then
  names=$(backend_packages)
  packages=()
  while IFS= read -r name; do packages+=(-p "$name"); done <<<"$names"
  check_rust . "${packages[@]}"
elif [[ -d crates || -d apps/metegd ]]; then
  echo 'Backend sources exist but root Cargo.toml is missing' >&2
  exit 1
elif [[ ! -f experiments/parallel-calls/Cargo.toml ]]; then
  echo 'No Meteg Rust project found' >&2
  exit 1
fi
if [[ -f experiments/parallel-calls/Cargo.toml ]]; then
  check_rust experiments/parallel-calls
fi

# Use a separate in-memory DB and a disposable Git repository.
python3 - <<'PY'
from pathlib import Path
import sqlite3
db = sqlite3.connect(":memory:")
for name in ("contract", "cases"):
    db.executescript(Path(f"experiments/acceptance/{name}.sql").read_text(encoding="utf-8"))
count = db.execute("SELECT count(*) FROM assertions").fetchone()[0]
if count < 25:
    raise SystemExit(f"Expected at least 25 acceptance checks, got {count}")
print(f"SQLite acceptance checks passed: {count}")
PY
python3 experiments/merge_gate.py
echo 'Meteg backend checks passed'
