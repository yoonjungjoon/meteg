-- Executable projection of the local candidate gate, not a product migration.
-- Only the coordinator can write these tables. Policy and candidate IDs are immutable versions.
PRAGMA foreign_keys = ON;

CREATE TABLE runs (
    run_id TEXT PRIMARY KEY NOT NULL,
    base_sha TEXT NOT NULL,
    policy_id TEXT NOT NULL,
    candidate_id TEXT,
    revision INTEGER NOT NULL,
    state TEXT NOT NULL
) STRICT;

-- Only the required producers of the final candidate appear in this projection.
CREATE TABLE producers (
    run_id TEXT NOT NULL REFERENCES runs,
    task_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    author_id TEXT NOT NULL,
    state TEXT NOT NULL,
    artifact_id TEXT,
    PRIMARY KEY (run_id, task_id)
) STRICT;

CREATE TABLE candidates (
    candidate_id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES runs,
    base_sha TEXT NOT NULL,
    policy_id TEXT NOT NULL,
    head_sha TEXT NOT NULL
) STRICT;

CREATE TABLE inputs (
    candidate_id TEXT NOT NULL REFERENCES candidates,
    task_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    artifact_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (candidate_id, task_id),
    UNIQUE (candidate_id, position)
) STRICT;

CREATE TABLE requirements (
    policy_id TEXT NOT NULL,
    check_id TEXT NOT NULL,
    issuer_kind TEXT NOT NULL CHECK (issuer_kind IN ('runner','reviewer','human')),
    PRIMARY KEY (policy_id, check_id)
) STRICT;

-- Start a new row before dispatch. A late report may close only its own row.
CREATE TABLE checks (
    candidate_id TEXT NOT NULL REFERENCES candidates,
    check_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    issuer_kind TEXT NOT NULL,
    issuer_id TEXT NOT NULL,
    verdict TEXT NOT NULL CHECK (verdict IN ('pending','pass','fail','error','skipped')),
    evidence_ref TEXT,
    PRIMARY KEY (candidate_id, check_id, generation)
) STRICT;

CREATE VIEW eligible AS
SELECT r.run_id, c.candidate_id, c.head_sha, r.revision
FROM runs AS r JOIN candidates AS c
  ON c.run_id = r.run_id AND c.candidate_id = r.candidate_id
 AND c.base_sha = r.base_sha AND c.policy_id = r.policy_id
WHERE r.state = 'verifying'
  AND EXISTS (SELECT 1 FROM producers p WHERE p.run_id = r.run_id)
  AND NOT EXISTS (
    SELECT 1 FROM producers p
    WHERE p.run_id = r.run_id AND (
      p.state <> 'submitted' OR NOT EXISTS (
        SELECT 1 FROM inputs i
        WHERE i.candidate_id = c.candidate_id AND i.task_id = p.task_id
          AND i.attempt_id = p.attempt_id AND i.artifact_id = p.artifact_id
      )
    )
  )
  AND NOT EXISTS (
    SELECT 1 FROM inputs i
    WHERE i.candidate_id = c.candidate_id AND NOT EXISTS (
      SELECT 1 FROM producers p WHERE p.run_id = r.run_id AND p.task_id = i.task_id
    )
  )
  AND EXISTS (SELECT 1 FROM requirements q WHERE q.policy_id = r.policy_id)
  AND NOT EXISTS (
    SELECT 1 FROM requirements q
    WHERE q.policy_id = r.policy_id AND NOT EXISTS (
      SELECT 1 FROM checks k
      WHERE k.candidate_id = c.candidate_id AND k.check_id = q.check_id
        AND k.generation = (
          SELECT max(n.generation) FROM checks n
          WHERE n.candidate_id = k.candidate_id AND n.check_id = k.check_id
        )
        AND k.issuer_kind = q.issuer_kind AND length(trim(k.issuer_id)) > 0
        AND k.verdict = 'pass' AND length(trim(k.evidence_ref)) > 0
        AND NOT EXISTS (
          SELECT 1 FROM producers p WHERE p.run_id = r.run_id AND p.author_id = k.issuer_id
        )
    )
  );
