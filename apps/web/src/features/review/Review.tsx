import { label } from '../labels'
import { useState, useEffect } from 'react'
import type { Client } from '../../api/client'
import type { Artifact, Candidate, Check, Diff, Command } from '../../api/generated'
import { useRead } from '../../api/hooks'
import type { Controls } from '../tasks/actions'
import { Panel, ReadError } from '../runs/Panel'

function Preview({ file }: { file: Artifact }) {
  return (
    <>
      <p className="subtle artifactInfo">
        {label(file.kind)} · {file.bytes} 바이트 · {file.digest}
      </p>
      {file.truncated && <b className="warn">일부만 표시됨</b>}
      <pre className="preview" tabIndex={0}>
        {file.preview}
      </pre>
    </>
  )
}
function Evidence({ client, id, run }: { client: Client; id: string; run: string }) {
  const [visible, show] = useState(false)
  const file = useRead(visible ? id : undefined, 0, (signal) =>
    client.get<Artifact>('artifacts/' + id, signal),
  )
  return (
    <>
      <button className="textButton evidenceButton" aria-expanded={visible} onClick={() => show(!visible)}>
        {visible ? '증거 닫기' : '증거 보기'}
      </button>
      <ReadError read={file} />
      {visible &&
        file.data &&
        (file.data.artifact_id === id && file.data.run_id === run ? (
          <Preview file={file.data} />
        ) : (
          <p className="warn">증거 식별자가 일치하지 않습니다.</p>
        ))}
    </>
  )
}

type Props = Controls & { client: Client; version: number; candidate?: string; latest: () => void }
function keyFor(c: Candidate) {
  return [
    c.candidate_id,
    c.revision,
    c.manifest_digest,
    c.approval_round,
    JSON.stringify(c.result),
    c.policy_id,
    ...c.checks.map((x) => [x.check_id, x.generation, x.approval_round, x.verdict].join(':')),
  ].join('/')
}
function Assessment({
  client,
  detail,
  enabled,
  commands,
  latest,
  c,
  stale,
}: Props & { c: Candidate; stale: boolean }) {
  const { run } = detail
  const [decision, set] = useState<{ approve: boolean; check: Check }>()
  const [reason, edit] = useState('')
  const id = c.candidate_id
  const result = 'head_sha' in c.result ? c.result.head_sha : c.result.report_id
  const read = useRead(id, 0, (signal) =>
    'head_sha' in c.result
      ? client.get<Diff | Artifact>('candidates/' + id + '/diff', signal)
      : client.get<Diff | Artifact>('artifacts/' + result, signal),
  )
  const item = read.data
  const matches =
    item &&
    ('patch' in item
      ? item.manifest_digest === c.manifest_digest && item.candidate_id === id
      : item.artifact_id === result && item.run_id === run.run_id)
  const locked =
    stale ||
    !enabled ||
    !matches ||
    !read.fresh ||
    c.state !== 'checking' ||
    run.current_candidate_id !== id ||
    c.revision !== run.revision ||
    c.policy_id !== run.policy_id
  function submit() {
    if (!decision || locked || !detail.allowed_actions.includes(decision.approve ? 'approve' : 'reject'))
      return
    const fields = {
      command_id: crypto.randomUUID(),
      expected_revision: c.revision,
      manifest_digest: c.manifest_digest,
      candidate_id: id,
      policy_id: c.policy_id,
      approval_round: c.approval_round,
      check_id: decision.check.check_id,
      generation: decision.check.generation,
      ...c.result,
    }
    const body: Command = decision.approve
      ? { ...fields, type: 'approve' }
      : { ...fields, type: 'reject', reason }
    set(undefined)
    void commands.submit({ run: run.run_id, body })
  }
  return (
    <>
      <h3>
        {id} · {label(c.state)} · 승인 {c.approval_round}회차
      </h3>
      <p>
        {c.base_sha.slice(0, 10)} → {result.slice(0, 10)} · {c.policy_id}
      </p>
      <details>
        <summary>식별자 보기</summary>
        <p>
          실행 버전 {c.revision} · 기준 {c.base_sha} · 결과 {result}
        </p>
        <p>매니페스트 {c.manifest_digest}</p>
        <p>환경 {c.environment_digest}</p>
      </details>
      {(stale || run.current_candidate_id !== id) && (
        <div className="waitInfo">
          이전 검증 대상입니다.{' '}
          <button className="textButton" onClick={latest}>
            새 근거 보기
          </button>
        </div>
      )}
      {c.blockers.map((b, i) => (
        <p className="warn" key={i}>
          {label(b)}
        </p>
      ))}
      <ReadError read={read} />
      {item &&
        (!matches ? (
          <p className="warn">검토 대상과 근거가 일치하지 않아 판정할 수 없습니다.</p>
        ) : 'patch' in item ? (
          <>
            {item.truncated && <b className="warn">일부만 표시됨</b>}
            <pre className="preview patch" tabIndex={0}>
              {item.patch.split('\n').map((line, i) => (
                <span
                  key={i}
                  className={line.startsWith('+') ? 'done' : line.startsWith('-') ? 'failed' : ''}
                >
                  {i + 1} {line}
                  {'\n'}
                </span>
              ))}
            </pre>
          </>
        ) : (
          <Preview file={item} />
        ))}
      <h3>입력 {c.inputs.length}개</h3>
      {c.inputs.map((x) => (
        <div key={x.position}>
          {x.position} · {x.task_id} · {x.attempt_id} · {x.artifact_id}{' '}
          <Evidence id={x.artifact_id} run={run.run_id} client={client} />
        </div>
      ))}
      <h3>검증 근거</h3>
      {c.checks.map((x) => (
        <div className="checkRow" key={x.check_id}>
          <b>{x.check_id}</b> · {x.generation}차 · {label(x.issuer_kind)} · {label(x.verdict)}{' '}
          {x.reason && label(x.reason)}
          {x.evidence_id && <Evidence id={x.evidence_id} run={run.run_id} client={client} />}
          {x.can_review &&
            x.issuer_kind === 'human' &&
            x.verdict === 'pending' &&
            x.approval_round === c.approval_round && (
              <div className="pick">
                <button
                  className="standard"
                  disabled={locked || !detail.allowed_actions.includes('reject')}
                  onClick={() => set({ approve: false, check: x })}
                >
                  반려 사유 작성
                </button>
                <button
                  className="primary"
                  disabled={locked || !detail.allowed_actions.includes('approve')}
                  onClick={() => set({ approve: true, check: x })}
                >
                  승인 검토
                </button>
              </div>
            )}
        </div>
      ))}
      {decision && (
        <Panel title={decision.approve ? '승인 검토' : '반려 사유 작성'} close={() => set(undefined)}>
          <p>
            {id} · {result} · {c.approval_round}회차 · {decision.check.check_id}
          </p>
          {!decision.approve && (
            <label>
              반려 사유
              <textarea value={reason} maxLength={2048} onChange={(e) => edit(e.target.value)} />
            </label>
          )}
          {locked && <p className="warn">대상과 연결 상태를 다시 확인해 주세요.</p>}
          <div className="dialogActions">
            <button className="standard" onClick={() => set(undefined)}>
              돌아가기
            </button>
            <button
              className="primary"
              onClick={submit}
              disabled={locked || (!decision.approve && !reason.trim())}
            >
              {decision.approve ? '승인 기록' : '반려하기'}
            </button>
          </div>
        </Panel>
      )}
    </>
  )
}

export function Review(props: Props) {
  const id = props.candidate ?? props.detail.run.current_candidate_id
  const [pinned, pin] = useState<Candidate>()
  const read = useRead(id ?? undefined, props.version, (signal) =>
    props.client.get<Candidate>('candidates/' + id, signal),
  )
  const current = read.data
  const c = pinned ?? current
  useEffect(() => {
    if (!pinned && current) pin(current)
  }, [pinned, current])
  return (
    <div className="alternate assessment">
      <ReadError read={read} />
      {!id && <p>검증할 후보가 아직 없습니다.</p>}
      {c && c.run_id === props.detail.run.run_id && c.candidate_id === id && (
        <Assessment
          key={keyFor(c)}
          {...props}
          c={c}
          stale={!read.fresh || !current || keyFor(c) !== keyFor(current)}
          latest={() => {
            pin(current)
            props.latest()
          }}
        />
      )}
    </div>
  )
}
