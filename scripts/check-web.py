"""Run the M3 browser checks on a clean copy without replacing a developer's dist or modules."""

from pathlib import Path
import shutil
import subprocess
import tempfile

WEB = Path(__file__).resolve().parents[1] / "apps" / "web"


def main():
    with tempfile.TemporaryDirectory(prefix="meteg-ui-") as tmp:
        work = Path(tmp) / "web"
        shutil.copytree(WEB, work, ignore=shutil.ignore_patterns("dist", "node_modules", ".env*"))
        for args in (["ci", "--ignore-scripts", "--no-fund", "--no-audit"], ["test"], ["run", "test:ui"]):
            subprocess.run(["npm", *args], cwd=work, check=True)


if __name__ == "__main__":
    main()
