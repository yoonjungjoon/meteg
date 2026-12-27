"""Run two independent edits and verify their combined behavior in a temporary Git repo.

Requires Python 3.10+ and Git. No network, model, or existing checkout is used.
The expected first integration failure is part of the experiment.
"""

import os
import subprocess
import sys
import tempfile
from pathlib import Path

BASE_PARSER = """\
def parse(raw):
    return raw.strip() or None
"""
DECIMAL_PARSER = """\
from decimal import Decimal

def parse(raw):
    text = raw.strip()
    return Decimal(text) if text else None
"""
BASE_EXPORT = """\
def export(values):
    return [str(value) for value in values if value is not None]
"""
STREAM_EXPORT = """\
def export(values):
    for value in values:
        if value:
            yield str(value)
"""
FIXED_EXPORT = STREAM_EXPORT.replace("if value:", "if value is not None:")

# The same observer runs outside the two editable files on every revision.
CHECK = """\
import json
from parser_impl import parse
from exporter import export

actual = list(export(map(parse, ["0", " ", "10.50"])))
print(json.dumps(actual))
raise SystemExit(0 if actual == ["0", "10.50"] else 1)
"""


def experiment(root: Path) -> None:
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(root),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_AUTHOR_NAME": "Local Experiment",
        "GIT_AUTHOR_EMAIL": "test@example.invalid",
        "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
        "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
    }
    env["GIT_COMMITTER_NAME"] = env["GIT_AUTHOR_NAME"]
    env["GIT_COMMITTER_EMAIL"] = env["GIT_AUTHOR_EMAIL"]

    def git(cwd: Path, *args: str) -> str:
        result = subprocess.run(
            ["git", *args],
            cwd=cwd,
            env=env,
            text=True,
            check=True,
            stdout=subprocess.PIPE,
        )
        return result.stdout.strip()

    repo = root / "base"
    repo.mkdir()
    git(repo, "init", "--quiet", "--initial-branch=main", "--template=")
    (repo / "parser_impl.py").write_text(BASE_PARSER)
    (repo / "exporter.py").write_text(BASE_EXPORT)
    git(repo, "add", "parser_impl.py", "exporter.py")
    git(repo, "commit", "-qm", "Base")

    def checkout(name: str, start: str = "main") -> Path:
        path = root / name
        git(repo, "worktree", "add", "-q", "-b", name, str(path), start)
        return path

    def edit(path: Path, filename: str, content: str, message: str) -> None:
        (path / filename).write_text(content)
        git(path, "commit", "-qm", message, "--", filename)

    def check(path: Path, *, expect_loss: bool = False) -> None:
        head = git(path, "rev-parse", "HEAD")
        run = subprocess.run(
            [sys.executable, "-E", "-s", "-B", "-c", CHECK],
            cwd=path,
            env=env,
            text=True,
            check=False,
            stdout=subprocess.PIPE,
        )
        observed = run.returncode, run.stdout.strip()
        print(f"{path.name:12} {head[:12]}  exit={observed[0]}  {observed[1]}")
        expected = (1, '["10.50"]') if expect_loss else (0, '["0", "10.50"]')
        if observed != expected or git(path, "status", "--porcelain"):
            raise RuntimeError(f"Unexpected result or dirty checkout at {head}")

    check(repo)
    a, b = checkout("A"), checkout("B")
    edit(a, "parser_impl.py", DECIMAL_PARSER, "Parse exact decimals")
    edit(b, "exporter.py", STREAM_EXPORT, "Stream nonempty values")
    check(a)
    check(b)

    def integrate(name: str) -> Path:
        path = checkout(name, "A")
        git(path, "merge", "--no-ff", "-qm", name, "B")
        return path

    check(integrate("A+B"), expect_loss=True)
    edit(b, "exporter.py", FIXED_EXPORT, "Skip missing values only")
    check(b)
    check(integrate("A+B-fixed"))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="meteg-check-") as tmp:
        experiment(Path(tmp))
