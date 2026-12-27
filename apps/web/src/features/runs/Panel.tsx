import { label } from '../labels'
import { useEffect, useRef, useState } from 'react'
import { X } from 'lucide-react'
import { pages, type Client } from '../../api/client'
import { useRead, type Commands } from '../../api/hooks'
import type { Project, ProjectDetail, RunSummary, RunState } from '../../api/generated'
import { micros, money, balance } from '../../api/values'

export function Panel({
  title,
  close,
  children,
}: {
  title: string
  close: () => void
  children: React.ReactNode
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    return () => dialog.close()
  }, [])
  return (
    <dialog className="liveDialog" ref={ref} aria-label={title} onCancel={close}>
      <div className="dialogContent">
        <div className="between">
          <h2>{title}</h2>
          <button className="iconButton" aria-label="닫기" onClick={close}>
            <X size={19} />
          </button>
        </div>
        {children}
      </div>
    </dialog>
  )
}

export function ReadError({ read }: { read: { error?: string; retry: () => void } }) {
  return read.error ? (
    <div className="waitInfo" role="alert">
      {read.error}{' '}
      <button className="textButton" onClick={read.retry}>
        다시 조회
      </button>
    </div>
  ) : null
}

export function Notice({ commands: c }: { commands: Commands }) {
  return c.busy || c.notice ? (
    <div className="liveNotice" role="status">
      {c.busy ? '처리 결과 확인 중' : c.notice}
      {!c.busy &&
        (c.retry ? (
          <button className="standard" onClick={c.retry}>
            같은 요청 확인
          </button>
        ) : (
          <button className="iconButton" onClick={c.dismiss} aria-label="안내 닫기">
            <X size={16} />
          </button>
        ))}
    </div>
  ) : null
}

export const labels: Record<RunState, string> = {
  planning: '계획 중',
  running: '실행 중',
  integrating: '통합 중',
  verifying: '검증 중',
  blocked: '보류',
  cancelling: '중지 요청됨 · 정리 중',
  cancelled: '취소됨',
  failed: '실패',
  accepted: '로컬 후보 수락됨',
}

export function Costs({ run }: { run: RunSummary }) {
  const costs = run.costs
  const { available, overrun } = balance(costs)
  return (
    <details className="budget">
      <summary>
        가용 {money(available, true)} / 한도 {money(costs.budget_micro_usd, true)}{' '}
        {overrun > 0n && <b className="warn">초과 {money(overrun, true)}</b>}
      </summary>
      <p>
        확정 {money(costs.spent_micro_usd)} · 예약 {money(costs.held_micro_usd)} (미확정{' '}
        {money(costs.uncertain_micro_usd)} 포함) · 가용 {money(available)} / 한도{' '}
        {money(costs.budget_micro_usd)}
      </p>
      <p>{run.goal}</p>
      <p>
        {run.base_ref} · <code>{run.base_sha}</code> · 버전 {run.revision}
      </p>
    </details>
  )
}

type NewProps = {
  client: Client
  projects: Project[]
  selected?: string
  commands: Commands
  online: boolean
  close: () => void
}
export function NewRun({ client, projects, selected, commands, online, close }: NewProps) {
  const [project, choose] = useState(selected || projects[0]?.project_id)
  const [policy, setPolicy] = useState('')
  const [goal, setGoal] = useState('')
  const [budget, setBudget] = useState('')
  const [deadline, setDeadline] = useState('')
  const [previous, setPrevious] = useState('')
  const [refresh, bump] = useState(0)
  const read = useRead(project, refresh, (signal) => client.get<ProjectDetail>('projects/' + project, signal))
  const data = read.data
  const active = data?.policies.find((p) => p.policy_id === policy) ?? data?.policies[0]
  const amount = micros(budget)
  const end = Date.parse(deadline)
  const past = !!deadline && !(end > Date.now())
  const ready =
    online &&
    amount &&
    !past &&
    goal.trim() &&
    goal.length <= 16384 &&
    read.fresh &&
    data &&
    active &&
    !commands.locked
  useEffect(() => {
    if (commands.error?.problem.code === 'base_changed') {
      setPrevious(data?.base_sha ?? '')
      bump((n) => n + 1)
    }
  }, [commands.error])

  function send() {
    if (!ready || !data || !amount || !active || (deadline && Date.now() >= end)) return
    void commands.submit({
      body: {
        command_id: crypto.randomUUID(),
        project_id: project,
        goal,
        policy_id: active.policy_id,
        base_ref: data.base_ref,
        base_sha: data.base_sha,
        budget_micro_usd: amount,
        ...(deadline ? { deadline_ms: String(end) } : {}),
      },
    })
  }
  return (
    <Panel title="새 실행" close={close}>
      {projects.length ? (
        <>
          <label>
            프로젝트
            <select
              value={project}
              onChange={(e) => {
                choose(e.target.value)
                setPolicy('')
                setPrevious('')
              }}
            >
              {projects.map((p) => (
                <option key={p.project_id} value={p.project_id}>
                  {p.name}
                </option>
              ))}
            </select>
          </label>
          <ReadError read={read} />
          {previous && (
            <p className="warn">
              이전 SHA <code>{previous}</code>
            </p>
          )}
          {data && (
            <details>
              <summary>
                기준 {data.base_ref} · <code>{data.base_sha.slice(0, 10)}</code>
              </summary>
              <code>{data.base_sha}</code>{' '}
              <button
                className="textButton"
                onClick={() => navigator.clipboard.writeText(data.base_sha).catch(() => {})}
              >
                전체 SHA 복사
              </button>
            </details>
          )}
          <label>
            목표
            <textarea rows={3} value={goal} maxLength={16384} onChange={(e) => setGoal(e.target.value)} />
          </label>
          {active && data ? (
            <>
              <label>
                검증 정책
                <select value={active.policy_id} onChange={(e) => setPolicy(e.target.value)}>
                  {data.policies.map((p) => (
                    <option key={p.policy_id} value={p.policy_id}>
                      {p.policy_id} · 버전 {p.version}
                    </option>
                  ))}
                </select>
              </label>
              <ul className="subtle">
                {active.required_checks.map((check) => (
                  <li key={check.check_id}>
                    {check.description} · {label(check.issuer_kind)}
                  </li>
                ))}
              </ul>
            </>
          ) : (
            data && <p>사용 가능한 검증 정책이 없습니다.</p>
          )}
          <label>
            비용 한도 (USD)
            <input
              inputMode="decimal"
              placeholder="예시 2.50"
              value={budget}
              onChange={(e) => setBudget(e.target.value)}
            />
          </label>
          {budget && !amount && <p className="warn">0 이상의 금액을 소수 여섯 자리 이내로 입력하세요.</p>}
          <label>
            기한 (선택 · {Intl.DateTimeFormat().resolvedOptions().timeZone})
            <input type="datetime-local" value={deadline} onChange={(e) => setDeadline(e.target.value)} />
          </label>
          {past && <p className="warn">미래 시각을 지정해 주세요.</p>}
          {data && amount && (
            <p>
              {data.project.name} / {data.base_ref}@{data.base_sha.slice(0, 8)} · 최대 {money(amount)}
            </p>
          )}
          <Notice commands={commands} />
          <div className="dialogActions">
            <button className="standard" onClick={close}>
              돌아가기
            </button>
            <button className="primary" disabled={!ready} onClick={send}>
              실행 요청
            </button>
          </div>
        </>
      ) : (
        <p>등록된 프로젝트가 없습니다. 로컬 설정에서 저장소를 등록해 주세요.</p>
      )}
    </Panel>
  )
}

export function History({
  client,
  projects,
  select,
}: {
  client: Client
  projects: Project[]
  select: (id: string) => void
}) {
  const [project, choose] = useState('')
  const [state, filter] = useState('')
  const [limit, more] = useState(1)
  const params = new URLSearchParams()
  if (project) params.set('project_id', project)
  if (state) params.set('state', state)
  const url = 'runs?' + params
  const read = useRead(url, limit, (signal) => pages<RunSummary>(client, url, signal, limit))
  return (
    <>
      <label>
        프로젝트
        <select
          value={project}
          onChange={(e) => {
            choose(e.target.value)
            more(1)
          }}
        >
          <option value="">모든 프로젝트</option>
          {projects.map((p) => (
            <option key={p.project_id} value={p.project_id}>
              {p.name}
            </option>
          ))}
        </select>
      </label>
      <label>
        실행 상태
        <select
          value={state}
          onChange={(e) => {
            filter(e.target.value)
            more(1)
          }}
        >
          <option value="">모든 상태</option>
          {Object.entries(labels).map(([id, label]) => (
            <option value={id} key={id}>
              {label}
            </option>
          ))}
        </select>
      </label>
      <ReadError read={read} />
      {read.data?.items.map((r) => (
        <button key={r.run_id} className="listRow" onClick={() => select(r.run_id)}>
          <span>
            {r.goal}
            <small>
              {labels[r.state] ?? r.state} · {r.run_id} · 확정 {money(r.costs.spent_micro_usd, true)}
            </small>
          </span>
        </button>
      ))}
      {read.data?.more && (
        <button className="textButton" onClick={() => more((n) => n + 1)}>
          더 보기
        </button>
      )}
      {read.data?.items.length === 0 && <p>조건에 맞는 실행이 없습니다.</p>}
    </>
  )
}
