"""Probe a private Hermes v1.1.1 board. Run as a script with Hermes on PYTHONPATH."""

import json
import os
import tempfile
from contextlib import closing
from pathlib import Path
from unittest.mock import patch


def require(value: object) -> None:
    if not value:
        raise RuntimeError("Observed behavior differs from the recorded v1.1.1 result")


def probe(root: Path) -> None:
    # Hermes reads environment variables at import time. Import inside the isolated HOME.
    from hermes_cli import kanban_db as kb
    from hermes_cli import kanban_db_connect as db
    from hermes_cli.kanban_swarm import SwarmWorkerSpec, create_swarm

    for mode in ("fail", "pass", "block", "tool-fail"):
        board = root / f"{mode}.db"
        with closing(db.connect(board)) as conn:
            graph = create_swarm(
                conn,
                goal="Review two pieces of work",
                workers=[
                    SwarmWorkerSpec(f"worker-{n}", n, f"Implement {n}") for n in "AB"
                ],
                verifier_assignee="reviewer",
                synthesizer_assignee="writer",
            )
            ids = [
                graph.root_id,
                *graph.worker_ids,
                graph.verifier_id,
                graph.synthesizer_id,
            ]
            print(mode, "initial", [kb.get_task(conn, i).status for i in ids])
            for worker_id in graph.worker_ids:
                task = kb.claim_task(conn, worker_id)
                require(
                    kb.complete_task(
                        conn,
                        task.id,
                        summary="Unit completed.",
                        expected_run_id=task.current_run_id,
                    )
                )
                print(mode, task.title, [kb.get_task(conn, i).status for i in ids])

            review = kb.claim_task(conn, graph.verifier_id)
            require(not review.goal_mode and review.completion_contract == "local-only")
            summary = (
                "All checks passed."
                if mode == "pass"
                else "FAIL. Unit B lacks evidence."
            )
            if mode == "block":
                require(
                    kb.block_task(
                        conn,
                        review.id,
                        reason=summary,
                        kind="needs_input",
                        expected_run_id=review.current_run_id,
                    )
                )
                kb.recompute_ready(conn)
            elif mode == "tool-fail":
                with patch.dict(
                    os.environ,
                    HERMES_KANBAN_DB=str(board),
                    HERMES_KANBAN_TASK=review.id,
                    HERMES_PROFILE="reviewer",
                    HERMES_KANBAN_RUN_ID=str(review.current_run_id),
                ):
                    from tools.kanban_tools import _handle_complete

                    response = _handle_complete(
                        {"summary": summary, "metadata": {"gate": "fail"}}
                    )
                    require(json.loads(response)["ok"])
            else:
                require(
                    kb.complete_task(
                        conn,
                        review.id,
                        summary=summary,
                        metadata={"gate": mode},
                        expected_run_id=review.current_run_id,
                    )
                )
            saved = kb.latest_run(conn, review.id).metadata
            states = [kb.get_task(conn, i).status for i in ids]
            print(mode, "result", states, saved)
            require(
                states[-2:]
                == (["blocked", "todo"] if mode == "block" else ["done", "ready"])
            )
            require(
                bool(kb.claim_task(conn, graph.synthesizer_id)) == (mode != "block")
            )

    with closing(db.connect(root / "pr.db")) as conn:
        task_id = kb.create_task(
            conn, title="PR check", assignee=None, completion_contract="sample/repo"
        )
        task = kb.claim_task(conn, task_id)
        ok = kb.complete_task(
            conn,
            task_id,
            summary="All checks passed.",
            metadata={"gate": "pass"},
            expected_run_id=task.current_run_id,
        )
        current = kb.get_task(conn, task_id)
        print("PR without published_pr", ok, current.status, current.last_failure_error)
        require(
            not ok
            and current.status == "running"
            and "PR acceptance missing" in current.last_failure_error
        )


if __name__ == "__main__":
    with (
        tempfile.TemporaryDirectory(prefix="hermes-probe-") as home,
        patch.dict(
            os.environ,
            {"PATH": os.defpath, "HOME": home, "HERMES_HOME": home + "/.hermes"},
            clear=True,
        ),
    ):
        probe(Path(home))
