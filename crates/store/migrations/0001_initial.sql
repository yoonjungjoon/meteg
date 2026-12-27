-- schema: 01 roots
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TABLE daemon_epochs (
  epoch_id TEXT PRIMARY KEY, started_ms INTEGER NOT NULL, stopped_ms INTEGER
) STRICT;

CREATE TABLE projects (
  project_id TEXT PRIMARY KEY, name TEXT NOT NULL,
  git_common_dir TEXT NOT NULL UNIQUE, created_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE policies (
  policy_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects,
  version INTEGER NOT NULL CHECK(version > 0),
  policy_json TEXT NOT NULL, digest TEXT NOT NULL, created_ms INTEGER NOT NULL,
  UNIQUE(project_id, version), UNIQUE(project_id, policy_id)
) STRICT;

CREATE TABLE requirements (
  policy_id TEXT NOT NULL REFERENCES policies, check_id TEXT NOT NULL,
  issuer_kind TEXT NOT NULL CHECK(issuer_kind IN ('runner','reviewer','human')),
  spec_json TEXT NOT NULL,
  PRIMARY KEY(policy_id, check_id), UNIQUE(policy_id, check_id, issuer_kind)
) STRICT;

CREATE TABLE runs (
  run_id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects,
  policy_id TEXT NOT NULL, goal TEXT NOT NULL, base_ref TEXT NOT NULL, base_sha TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('planning','running','integrating','verifying',
    'blocked','cancelling','cancelled','failed','accepted')),
  revision INTEGER NOT NULL DEFAULT 0 CHECK(revision >= 0),
  budget_micro_usd INTEGER NOT NULL CHECK(budget_micro_usd >= 0),
  current_candidate_id TEXT, blocked_reason TEXT, deadline_ms INTEGER,
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
  UNIQUE(run_id, project_id),
  FOREIGN KEY(project_id, policy_id) REFERENCES policies(project_id, policy_id),
  FOREIGN KEY(run_id, current_candidate_id) REFERENCES candidates(run_id, candidate_id),
  CHECK(state NOT IN ('verifying','accepted') OR current_candidate_id IS NOT NULL)
) STRICT;
CREATE INDEX runs_dashboard ON runs(project_id, state, updated_ms DESC);
-- schema: 02 tasks
CREATE TABLE tasks (
  task_id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs,
  role TEXT NOT NULL, contract_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('waiting','ready','running','submitted',
    'blocked','cancelled','failed')),
  priority INTEGER NOT NULL DEFAULT 0, ready_ms INTEGER, deadline_ms INTEGER,
  generation INTEGER NOT NULL DEFAULT 0 CHECK(generation >= 0),
  current_attempt_id TEXT, output_pos INTEGER CHECK(output_pos > 0),
  UNIQUE(run_id, task_id), UNIQUE(run_id, output_pos),
  FOREIGN KEY(run_id, task_id, generation, current_attempt_id)
    REFERENCES attempts(run_id, task_id, generation, attempt_id),
  CHECK(state NOT IN ('running','submitted') OR current_attempt_id IS NOT NULL)
) STRICT;
CREATE INDEX tasks_ready ON tasks(run_id, priority DESC, ready_ms, task_id)
  WHERE state = 'ready';

CREATE TABLE dependencies (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, parent_id TEXT NOT NULL,
  PRIMARY KEY(run_id, task_id, parent_id), CHECK(task_id <> parent_id),
  FOREIGN KEY(run_id, task_id) REFERENCES tasks(run_id, task_id),
  FOREIGN KEY(run_id, parent_id) REFERENCES tasks(run_id, task_id)
) STRICT;
CREATE INDEX dependencies_children ON dependencies(run_id, parent_id, task_id);

CREATE TABLE attempts (
  attempt_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, task_id TEXT NOT NULL,
  generation INTEGER NOT NULL CHECK(generation > 0),
  epoch_id TEXT NOT NULL REFERENCES daemon_epochs, actor_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('leased','executing','submitted','failed','cancelled','unknown')),
  lease_until_ms INTEGER NOT NULL, heartbeat_ms INTEGER NOT NULL,
  started_ms INTEGER NOT NULL, ended_ms INTEGER, outcome_json TEXT,
  UNIQUE(task_id, generation), UNIQUE(run_id, attempt_id),
  UNIQUE(run_id, task_id, attempt_id), UNIQUE(run_id, task_id, generation, attempt_id),
  FOREIGN KEY(run_id, task_id) REFERENCES tasks(run_id, task_id)
) STRICT;
CREATE UNIQUE INDEX attempts_live ON attempts(task_id) WHERE state IN ('leased','executing');
CREATE INDEX attempts_expiry ON attempts(lease_until_ms) WHERE state IN ('leased','executing');

CREATE TABLE artifacts (
  artifact_id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs,
  kind TEXT NOT NULL, relative_path TEXT NOT NULL CHECK(length(trim(relative_path)) > 0),
  digest TEXT NOT NULL CHECK(length(trim(digest)) > 0),
  bytes INTEGER NOT NULL CHECK(bytes >= 0), created_ms INTEGER NOT NULL,
  UNIQUE(run_id, artifact_id)
) STRICT;

CREATE TABLE submissions (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  artifact_id TEXT NOT NULL, base_sha TEXT NOT NULL, commit_sha TEXT, created_ms INTEGER NOT NULL,
  PRIMARY KEY(run_id, task_id, attempt_id),
  FOREIGN KEY(run_id, task_id, attempt_id) REFERENCES attempts(run_id, task_id, attempt_id),
  FOREIGN KEY(run_id, artifact_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;

CREATE TABLE attempt_inputs (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  parent_id TEXT NOT NULL, parent_attempt_id TEXT NOT NULL,
  PRIMARY KEY(run_id, attempt_id, parent_id), CHECK(task_id <> parent_id),
  FOREIGN KEY(run_id, task_id, attempt_id) REFERENCES attempts(run_id, task_id, attempt_id),
  FOREIGN KEY(run_id, parent_id, parent_attempt_id)
    REFERENCES submissions(run_id, task_id, attempt_id)
) STRICT;

CREATE TABLE rework_counts (
  run_id TEXT NOT NULL, task_id TEXT NOT NULL, defect_key TEXT NOT NULL,
  retries INTEGER NOT NULL CHECK(retries >= 0),
  PRIMARY KEY(run_id, task_id, defect_key),
  FOREIGN KEY(run_id, task_id) REFERENCES tasks(run_id, task_id)
) STRICT;
-- schema: 03 inference
CREATE TABLE sessions (
  session_id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs,
  role TEXT NOT NULL, created_ms INTEGER NOT NULL, UNIQUE(run_id, session_id)
) STRICT;

CREATE TABLE turns (
  turn_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, session_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL, turn_no INTEGER NOT NULL CHECK(turn_no > 0),
  state TEXT NOT NULL CHECK(state IN ('waiting','active','done','failed','cancelled','unknown')),
  context_id TEXT NOT NULL, result_id TEXT, created_ms INTEGER NOT NULL,
  UNIQUE(session_id, turn_no), UNIQUE(run_id, turn_id),
  FOREIGN KEY(run_id, session_id) REFERENCES sessions(run_id, session_id),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  FOREIGN KEY(run_id, context_id) REFERENCES artifacts(run_id, artifact_id),
  FOREIGN KEY(run_id, result_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;
CREATE UNIQUE INDEX turns_one_active ON turns(session_id) WHERE state = 'active';

CREATE TABLE calls (
  call_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, turn_id TEXT NOT NULL,
  try_no INTEGER NOT NULL CHECK(try_no > 0), provider TEXT NOT NULL,
  account_key TEXT NOT NULL, model_group TEXT NOT NULL, model TEXT NOT NULL,
  provider_request_id TEXT, epoch_id TEXT REFERENCES daemon_epochs,
  state TEXT NOT NULL CHECK(state IN ('queued','reserved','in_flight','succeeded',
    'failed','cancelled','interrupted','unknown')),
  slot INTEGER CHECK(slot BETWEEN 1 AND 16),
  queued_ms INTEGER NOT NULL, not_before_ms INTEGER NOT NULL, intent_ms INTEGER,
  sent_ns INTEGER, headers_ns INTEGER, first_token_ns INTEGER, ended_ns INTEGER,
  ended_ms INTEGER, http_status INTEGER, reason TEXT,
  UNIQUE(turn_id, try_no),
  FOREIGN KEY(run_id, turn_id) REFERENCES turns(run_id, turn_id),
  CHECK((state IN ('reserved','in_flight')) = (slot IS NOT NULL)),
  CHECK(slot IS NULL OR epoch_id IS NOT NULL),
  CHECK(state <> 'in_flight' OR intent_ms IS NOT NULL),
  CHECK(ended_ns IS NULL OR sent_ns IS NULL OR ended_ns >= sent_ns)
) STRICT;
CREATE UNIQUE INDEX calls_global_slot ON calls(slot) WHERE slot IS NOT NULL;
CREATE UNIQUE INDEX calls_one_live ON calls(turn_id)
  WHERE state IN ('queued','reserved','in_flight');
CREATE INDEX calls_due ON calls(not_before_ms, queued_ms, run_id) WHERE state = 'queued';
CREATE INDEX calls_by_run ON calls(run_id, state);
CREATE INDEX calls_rate ON calls(provider, account_key, intent_ms, model_group);

CREATE TABLE reservations (
  call_id TEXT PRIMARY KEY REFERENCES calls, price_version TEXT NOT NULL,
  reserved_micro_usd INTEGER NOT NULL CHECK(reserved_micro_usd >= 0),
  estimate_in INTEGER NOT NULL CHECK(estimate_in >= 0),
  max_out INTEGER NOT NULL CHECK(max_out >= 0),
  state TEXT NOT NULL CHECK(state IN ('held','uncertain','settled','released')),
  actual_micro_usd INTEGER CHECK(actual_micro_usd >= 0),
  usage_json TEXT, created_ms INTEGER NOT NULL, resolved_ms INTEGER,
  CHECK((state = 'settled') = (actual_micro_usd IS NOT NULL)),
  CHECK((state IN ('settled','released')) = (resolved_ms IS NOT NULL))
) STRICT;

CREATE VIEW run_costs AS
SELECT c.run_id,
  SUM(CASE WHEN b.state IN ('held','uncertain') THEN b.reserved_micro_usd ELSE 0 END) AS held,
  SUM(CASE WHEN b.state = 'settled' THEN b.actual_micro_usd ELSE 0 END) AS spent
FROM calls c JOIN reservations b ON b.call_id = c.call_id GROUP BY c.run_id;

CREATE TRIGGER calls_start_queued BEFORE INSERT ON calls
WHEN NEW.state <> 'queued'
BEGIN
  SELECT RAISE(ABORT, 'call must start queued');
END;

CREATE TRIGGER calls_admit BEFORE UPDATE OF state ON calls
WHEN NEW.state IN ('reserved','in_flight') AND NEW.state <> OLD.state
BEGIN
  SELECT RAISE(ABORT, 'invalid transition or inactive owner') WHERE NOT EXISTS (
    SELECT 1 FROM turns t JOIN attempts a ON a.attempt_id = t.attempt_id
    JOIN tasks k ON k.current_attempt_id = a.attempt_id
    JOIN runs r ON r.run_id = t.run_id
    WHERE t.turn_id = NEW.turn_id AND t.state = 'active'
      AND a.epoch_id = NEW.epoch_id AND a.state = 'executing' AND k.state = 'running'
      AND r.state IN ('planning','running','integrating','verifying')
      AND ((OLD.state = 'queued' AND NEW.state = 'reserved')
        OR (OLD.state = 'reserved' AND NEW.state = 'in_flight' AND OLD.slot = NEW.slot
          AND EXISTS (SELECT 1 FROM reservations b WHERE b.call_id = NEW.call_id AND b.state = 'held')))
  );
END;

CREATE TRIGGER turns_drain BEFORE UPDATE OF state ON turns
WHEN NEW.state <> 'active' AND EXISTS (
  SELECT 1 FROM calls WHERE turn_id = OLD.turn_id AND slot IS NOT NULL
)
BEGIN
  SELECT RAISE(ABORT, 'close active transport before turn');
END;

CREATE TRIGGER reservations_closed BEFORE UPDATE ON reservations
WHEN OLD.state IN ('released','settled')
BEGIN
  SELECT RAISE(ABORT, 'reservation already closed');
END;

CREATE TABLE quota_scopes (
  provider TEXT NOT NULL, account_key TEXT NOT NULL, model_group TEXT NOT NULL,
  limits_json TEXT NOT NULL, cooldown_until_ms INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(provider, account_key, model_group)
) STRICT;
-- schema: 04 execution
CREATE TABLE workspaces (
  workspace_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, project_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL, mode TEXT NOT NULL CHECK(mode IN ('read','write','integrate','check')),
  canonical_path TEXT NOT NULL, base_sha TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('preparing','active','quarantined','released')),
  writer_slot INTEGER CHECK(writer_slot IN (1,2)), scope_json TEXT NOT NULL,
  UNIQUE(run_id, attempt_id, workspace_id),
  FOREIGN KEY(run_id, project_id) REFERENCES runs(run_id, project_id),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  CHECK((mode = 'write') = (writer_slot IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX workspace_writer ON workspaces(project_id, writer_slot)
  WHERE mode = 'write' AND state <> 'released';
CREATE UNIQUE INDEX workspace_integrator ON workspaces(project_id)
  WHERE mode = 'integrate' AND state <> 'released';
CREATE UNIQUE INDEX workspace_path ON workspaces(canonical_path)
  WHERE mode <> 'read' AND state <> 'released';

CREATE TABLE tool_executions (
  tool_execution_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  workspace_id TEXT, occurrence INTEGER NOT NULL CHECK(occurrence > 0),
  tool_name TEXT NOT NULL, args_digest TEXT NOT NULL, intent_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('prepared','running','succeeded','failed','cancelled','unknown')),
  process_group TEXT, process_started_ms INTEGER, started_ms INTEGER, ended_ms INTEGER,
  exit_code INTEGER, result_id TEXT,
  UNIQUE(attempt_id, occurrence),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  FOREIGN KEY(run_id, attempt_id, workspace_id) REFERENCES workspaces(run_id, attempt_id, workspace_id),
  FOREIGN KEY(run_id, result_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;
CREATE INDEX tools_recover ON tool_executions(state, attempt_id)
  WHERE state IN ('prepared','running','unknown');

CREATE TABLE attempt_logs (
  run_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
  attempt_seq INTEGER NOT NULL CHECK(attempt_seq > 0),
  artifact_id TEXT NOT NULL, created_ms INTEGER NOT NULL,
  PRIMARY KEY(attempt_id, attempt_seq),
  FOREIGN KEY(run_id, attempt_id) REFERENCES attempts(run_id, attempt_id),
  FOREIGN KEY(run_id, artifact_id) REFERENCES artifacts(run_id, artifact_id)
) STRICT;
-- schema: 05 verification
CREATE TABLE candidates (
  candidate_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, project_id TEXT NOT NULL,
  policy_id TEXT NOT NULL, base_sha TEXT NOT NULL, head_sha TEXT, report_id TEXT,
  manifest_digest TEXT NOT NULL, environment_digest TEXT NOT NULL,
  approval_round INTEGER NOT NULL DEFAULT 1 CHECK(approval_round > 0),
  state TEXT NOT NULL CHECK(state IN ('built','checking','accepted','rejected','superseded')),
  created_ms INTEGER NOT NULL,
  UNIQUE(run_id, candidate_id), UNIQUE(run_id, candidate_id, policy_id),
  FOREIGN KEY(run_id, project_id) REFERENCES runs(run_id, project_id),
  FOREIGN KEY(project_id, policy_id) REFERENCES policies(project_id, policy_id),
  FOREIGN KEY(run_id, report_id) REFERENCES artifacts(run_id, artifact_id),
  CHECK((head_sha IS NOT NULL) <> (report_id IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX candidate_accepted ON candidates(run_id) WHERE state = 'accepted';

CREATE TABLE inputs (
  run_id TEXT NOT NULL, candidate_id TEXT NOT NULL, task_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL, position INTEGER NOT NULL CHECK(position > 0),
  PRIMARY KEY(candidate_id, task_id), UNIQUE(candidate_id, position),
  FOREIGN KEY(run_id, candidate_id) REFERENCES candidates(run_id, candidate_id),
  FOREIGN KEY(run_id, task_id, attempt_id) REFERENCES submissions(run_id, task_id, attempt_id)
) STRICT;

CREATE TABLE checks (
  run_id TEXT NOT NULL, candidate_id TEXT NOT NULL, policy_id TEXT NOT NULL,
  check_id TEXT NOT NULL, generation INTEGER NOT NULL CHECK(generation > 0),
  approval_round INTEGER NOT NULL CHECK(approval_round > 0),
  issuer_kind TEXT NOT NULL, issuer_id TEXT NOT NULL CHECK(length(trim(issuer_id)) > 0),
  verdict TEXT NOT NULL CHECK(verdict IN ('pending','pass','fail','request_changes',
    'inconclusive','error','skipped','cancelled')),
  reason TEXT, evidence_id TEXT UNIQUE, started_ms INTEGER NOT NULL, closed_ms INTEGER,
  PRIMARY KEY(candidate_id, check_id, generation),
  FOREIGN KEY(run_id, candidate_id, policy_id) REFERENCES candidates(run_id, candidate_id, policy_id),
  FOREIGN KEY(policy_id, check_id, issuer_kind) REFERENCES requirements(policy_id, check_id, issuer_kind),
  FOREIGN KEY(run_id, evidence_id) REFERENCES artifacts(run_id, artifact_id),
  CHECK((verdict = 'pending') = (closed_ms IS NULL)),
  CHECK(verdict <> 'pass' OR evidence_id IS NOT NULL)
) STRICT;
CREATE INDEX checks_pending ON checks(run_id, issuer_kind) WHERE verdict = 'pending';
-- schema: 06 delivery
CREATE TABLE commands (
  principal_id TEXT NOT NULL, command_id TEXT NOT NULL, run_id TEXT REFERENCES runs,
  kind TEXT NOT NULL, request_digest TEXT NOT NULL, expected_revision INTEGER,
  response_code INTEGER NOT NULL, response_json TEXT NOT NULL, created_ms INTEGER NOT NULL,
  PRIMARY KEY(principal_id, command_id), UNIQUE(run_id, principal_id, command_id)
) STRICT;

CREATE TABLE events (
  event_id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES runs,
  revision INTEGER NOT NULL, kind TEXT NOT NULL, payload_json TEXT NOT NULL,
  principal_id TEXT, command_id TEXT, source_id TEXT, source_event_id TEXT,
  created_ms INTEGER NOT NULL,
  FOREIGN KEY(run_id, principal_id, command_id) REFERENCES commands(run_id, principal_id, command_id),
  UNIQUE(source_id, source_event_id),
  CHECK((principal_id IS NULL) = (command_id IS NULL)),
  CHECK((source_id IS NULL) = (source_event_id IS NULL))
) STRICT;
CREATE INDEX events_by_run ON events(run_id, event_id);

CREATE TABLE outbox (
  dispatch_id TEXT PRIMARY KEY, event_id INTEGER NOT NULL REFERENCES events,
  kind TEXT NOT NULL, effect_key TEXT NOT NULL UNIQUE, payload_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('pending','claimed','done','cancelled','unknown')),
  owner_epoch TEXT REFERENCES daemon_epochs, lease_until_ms INTEGER,
  not_before_ms INTEGER NOT NULL, tries INTEGER NOT NULL DEFAULT 0 CHECK(tries >= 0),
  last_error TEXT,
  CHECK(state <> 'claimed' OR (owner_epoch IS NOT NULL AND lease_until_ms IS NOT NULL))
) STRICT;
CREATE INDEX outbox_due ON outbox(not_before_ms, dispatch_id) WHERE state = 'pending';
CREATE INDEX outbox_event ON outbox(event_id);
-- schema: 07 eligibility
CREATE VIEW eligible_candidates AS
SELECT r.run_id, r.revision, c.candidate_id, c.policy_id, c.base_sha,
       c.head_sha, c.report_id, c.manifest_digest, c.approval_round
FROM runs r JOIN candidates c
  ON c.run_id = r.run_id AND c.candidate_id = r.current_candidate_id
 AND c.policy_id = r.policy_id AND c.base_sha = r.base_sha
WHERE r.state = 'verifying' AND c.state = 'checking'
  AND EXISTS (SELECT 1 FROM tasks t WHERE t.run_id = r.run_id AND t.output_pos IS NOT NULL)
  AND NOT EXISTS (
    SELECT 1 FROM tasks t
    WHERE t.run_id = r.run_id AND t.output_pos IS NOT NULL AND (
      t.state <> 'submitted' OR NOT EXISTS (
        SELECT 1 FROM inputs i
        JOIN attempts a ON a.attempt_id = i.attempt_id
        JOIN submissions s ON s.run_id = i.run_id AND s.task_id = i.task_id AND s.attempt_id = i.attempt_id
        WHERE i.candidate_id = c.candidate_id AND i.task_id = t.task_id
          AND i.position = t.output_pos AND i.attempt_id = t.current_attempt_id
          AND a.state = 'submitted' AND s.base_sha = c.base_sha
      )
    )
  )
  AND NOT EXISTS (
    SELECT 1 FROM inputs i JOIN tasks t ON t.task_id = i.task_id
    WHERE i.candidate_id = c.candidate_id AND t.output_pos IS NULL
  )
  AND NOT EXISTS (
    WITH RECURSIVE lineage(task_id, attempt_id) AS (
      SELECT task_id, attempt_id FROM inputs WHERE candidate_id = c.candidate_id
      UNION
      SELECT x.parent_id, x.parent_attempt_id FROM lineage l
      JOIN attempt_inputs x ON x.attempt_id = l.attempt_id
    )
    SELECT 1 FROM lineage l JOIN tasks t ON t.task_id = l.task_id
    JOIN attempts a ON a.attempt_id = l.attempt_id
    WHERE t.state <> 'submitted' OR a.state <> 'submitted'
       OR t.current_attempt_id IS NOT l.attempt_id
       OR EXISTS (
         SELECT parent_id FROM dependencies WHERE run_id = c.run_id AND task_id = l.task_id
         EXCEPT SELECT parent_id FROM attempt_inputs WHERE run_id = c.run_id AND attempt_id = l.attempt_id
       )
       OR EXISTS (
         SELECT parent_id FROM attempt_inputs WHERE run_id = c.run_id AND attempt_id = l.attempt_id
         EXCEPT SELECT parent_id FROM dependencies WHERE run_id = c.run_id AND task_id = l.task_id
       )
  )
  AND EXISTS (SELECT 1 FROM requirements q WHERE q.policy_id = c.policy_id AND q.issuer_kind <> 'human')
  AND NOT EXISTS (
    SELECT 1 FROM requirements q WHERE q.policy_id = c.policy_id AND NOT EXISTS (
      SELECT 1 FROM checks k
      WHERE k.candidate_id = c.candidate_id AND k.check_id = q.check_id
        AND k.generation = (SELECT MAX(n.generation) FROM checks n
                            WHERE n.candidate_id = k.candidate_id AND n.check_id = k.check_id)
        AND k.verdict = 'pass' AND EXISTS (
          SELECT 1 FROM artifacts e WHERE e.artifact_id = k.evidence_id AND e.kind = 'check_receipt'
        )
        AND (k.issuer_kind <> 'human' OR k.approval_round = c.approval_round)
        AND NOT EXISTS (
          SELECT 1 FROM inputs i JOIN attempts a ON a.attempt_id = i.attempt_id
          WHERE i.candidate_id = c.candidate_id AND a.actor_id = k.issuer_id
        )
    )
  );
PRAGMA user_version = 1;
COMMIT;
