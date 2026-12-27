-- Run after contract.sql, using sqlite3 -bail on a new in-memory database.
CREATE TEMP TABLE assertions (
    description TEXT PRIMARY KEY NOT NULL,
    ok INTEGER NOT NULL CHECK (ok = 1)
) STRICT;

BEGIN IMMEDIATE;
INSERT INTO runs VALUES ('r','base','p','c',7,'verifying');
INSERT INTO producers VALUES
    ('r','a','a1',1,'alice','submitted','patch-a'),
    ('r','b','b2',2,'bob','running',NULL);
UPDATE producers SET artifact_id = 'obsolete', state = 'submitted'
 WHERE run_id = 'r' AND task_id = 'b' AND attempt_id = 'b1'
   AND generation = 1 AND state = 'running';
INSERT INTO assertions VALUES ('stale worker fenced', changes() = 0);
UPDATE producers SET artifact_id = 'patch-b', state = 'submitted'
 WHERE run_id = 'r' AND task_id = 'b' AND attempt_id = 'b2'
   AND generation = 2 AND state = 'running';
INSERT INTO assertions VALUES ('current worker submitted', changes() = 1);

INSERT INTO candidates VALUES ('c','r','base','p','head');
INSERT INTO inputs VALUES ('c','a','a1','patch-a',1), ('c','b','b2','patch-b',2);
INSERT INTO assertions VALUES ('no requirements', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO requirements VALUES ('p','integration','runner'), ('p','review','reviewer');
INSERT INTO checks VALUES ('c','integration',1,'runner','ci','pass','log1');
INSERT INTO assertions VALUES ('missing review', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','review',1,'reviewer','alice','pass','review1');
INSERT INTO assertions VALUES ('self review', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','review',2,'runner','ci','pass','review2');
INSERT INTO assertions VALUES ('wrong role', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','review',3,'reviewer','eve','fail','review3');
INSERT INTO assertions VALUES ('explicit fail', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','review',4,'reviewer','eve','pass',NULL);
INSERT INTO assertions VALUES ('missing evidence', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','review',5,'reviewer','eve','pass','review5');
INSERT INTO assertions VALUES ('eligible', EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','integration',2,'runner','ci','pending',NULL);
INSERT INTO assertions VALUES ('pending invalidates pass', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','integration',3,'runner','ci','error','log3');
UPDATE checks SET verdict = 'pass', evidence_ref = 'log2'
 WHERE candidate_id = 'c' AND check_id = 'integration' AND generation = 2 AND verdict = 'pending';
INSERT INTO assertions VALUES ('late older pass', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','integration',4,'runner','ci','skipped','log4');
INSERT INTO assertions VALUES ('skipped check', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO checks VALUES ('c','integration',5,'runner','ci','pass','log5');

-- Perturb one input at a time, retaining the same successful evidence.
UPDATE runs SET base_sha = 'moved';
INSERT INTO assertions VALUES ('base moved', NOT EXISTS (SELECT 1 FROM eligible));
UPDATE runs SET base_sha = 'base', policy_id = 'new';
INSERT INTO requirements VALUES ('new','review','reviewer');
INSERT INTO assertions VALUES ('policy changed', NOT EXISTS (SELECT 1 FROM eligible));
UPDATE runs SET policy_id = 'p';
UPDATE producers SET attempt_id = 'b3' WHERE task_id = 'b';
INSERT INTO assertions VALUES ('new attempt same patch', NOT EXISTS (SELECT 1 FROM eligible));
UPDATE producers SET attempt_id = 'b2', artifact_id = 'changed' WHERE task_id = 'b';
INSERT INTO assertions VALUES ('different patch', NOT EXISTS (SELECT 1 FROM eligible));
UPDATE producers SET artifact_id = 'patch-b', state = 'running' WHERE task_id = 'b';
INSERT INTO assertions VALUES ('worker still running', NOT EXISTS (SELECT 1 FROM eligible));
UPDATE producers SET state = 'submitted' WHERE task_id = 'b';
DELETE FROM inputs WHERE candidate_id = 'c' AND task_id = 'b';
INSERT INTO assertions VALUES ('missing input', NOT EXISTS (SELECT 1 FROM eligible));
INSERT INTO inputs VALUES ('c','b','b2','patch-b',2);
INSERT INTO inputs VALUES ('c','extra','extra1','extra-patch',3);
INSERT INTO assertions VALUES ('extra input', NOT EXISTS (SELECT 1 FROM eligible));
DELETE FROM inputs WHERE task_id = 'extra';
INSERT INTO candidates VALUES ('c2','r','base','p','head');
INSERT INTO inputs SELECT 'c2',task_id,attempt_id,artifact_id,position FROM inputs WHERE candidate_id = 'c';
UPDATE runs SET candidate_id = 'c2';
INSERT INTO assertions VALUES ('other candidate same SHA', NOT EXISTS (SELECT 1 FROM eligible));
UPDATE runs SET candidate_id = 'c', state = 'cancelled';
INSERT INTO assertions VALUES ('cancelled', NOT EXISTS (SELECT 1 FROM eligible));
UPDATE runs SET state = 'verifying';
COMMIT;

-- Model two serialized conditional writes. Events/command dedup are outside this projection.
BEGIN IMMEDIATE;
UPDATE runs SET state = 'accepted', revision = revision + 1
 WHERE run_id = 'r' AND EXISTS (SELECT 1 FROM eligible
  WHERE run_id = 'r' AND candidate_id = 'c' AND head_sha = 'wrong' AND revision = 7);
INSERT INTO assertions VALUES ('wrong head', changes() = 0);
UPDATE runs SET state = 'accepted', revision = revision + 1
 WHERE run_id = 'r' AND EXISTS (SELECT 1 FROM eligible
  WHERE run_id = 'r' AND candidate_id = 'c' AND head_sha = 'head' AND revision = 6);
INSERT INTO assertions VALUES ('stale revision', changes() = 0);
UPDATE runs SET state = 'accepted', revision = revision + 1
 WHERE run_id = 'r' AND EXISTS (SELECT 1 FROM eligible
  WHERE run_id = 'r' AND candidate_id = 'c' AND head_sha = 'head' AND revision = 7);
INSERT INTO assertions VALUES ('accept once', changes() = 1);
COMMIT;
BEGIN IMMEDIATE;
UPDATE runs SET state = 'accepted', revision = revision + 1
 WHERE run_id = 'r' AND EXISTS (SELECT 1 FROM eligible
  WHERE run_id = 'r' AND candidate_id = 'c' AND head_sha = 'head' AND revision = 7);
INSERT INTO assertions VALUES ('second accept refused', changes() = 0);
COMMIT;
SELECT count(*) AS passed_assertions FROM assertions;
SELECT run_id, state, revision FROM runs;
