import { useEffect, useRef, useState } from 'react'
import {
  ArrowLeft,
  Check,
  ChevronRight,
  Clipboard,
  FileText,
  GitBranch,
  SquareTerminal,
  X,
} from 'lucide-react'
import type { Call, Run } from './simulation'
import { clock, duration, events, first, group, status, type Tab } from './monitor'
import { Status, Empty } from './Calls'

export function priorCall(c: Call, calls: Call[]) {
  return calls.find((p) => p.runId === c.runId && c.turn === p.turn && p.tryNo === c.tryNo - 1)
}

export function WaitReason({ c, run, previous }: { c: Call; run: Run; previous?: Call }) {
  const available = Math.max(0, run.budget - run.spent - run.held)
  return (
    <div className="waitInfo">
      <strong>{status(c)}</strong>
      {c.reason === 'rate_limited' ? (
        <>
          {previous?.httpStatus === 429 && <p>같은 턴의 이전 요청이 HTTP 429 응답을 받았습니다.</p>}
          <p>
            {c.notBefore !== undefined
              ? `${clock(c.notBefore)} KST 이후에 다시 전송할 수 있습니다.`
              : '제공자 한도가 풀릴 때까지 기다립니다.'}
          </p>
        </>
      ) : c.reason === 'budget_exhausted' ? (
        <p>
          예산 ${run.budget.toFixed(2)} 중 확정 ${run.spent.toFixed(2)}, 예약 ${run.held.toFixed(2)}입니다.
          현재 가용액은 ${available.toFixed(2)}입니다.
        </p>
      ) : c.reason === 'capacity' ? (
        <p>점유가 운영 목표 아래로 내려가야 새 요청을 전송할 수 있습니다.</p>
      ) : (
        <p>이 호출에 기록된 대기 사유가 없습니다. 전역 수치만으로 원인을 알 수 없습니다.</p>
      )}
    </div>
  )
}

function Timing({ c, now }: { c: Call; now: number }) {
  const list = events(c)
  return (
    <section className="timing">
      <h3>호출 타임라인</h3>
      <ol>
        {list.map(({ name, at }, i) => {
          const base = c.sentAt ?? c.queuedAt
          return (
            <li key={name}>
              <i />
              <span>{name}</span>
              <span>{i === 0 ? clock(at) : at === base ? '0 ms' : '+' + duration(at - base)}</span>
            </li>
          )
        })}
        {group(c) !== 'ended' && (
          <li className={'current ' + c.phase}>
            <i />
            <span>{status(c)}</span>
            <span>{duration(now - list.at(-1)!.at)} 경과</span>
          </li>
        )}
      </ol>
      {c.sentAt !== null && (
        <div className="latency">
          <span>전송 전 대기</span>
          <b>{duration(c.sentAt - c.queuedAt)}</b>
        </div>
      )}
    </section>
  )
}

interface DetailProps {
  c: Call
  run: Run
  calls: Call[]
  now: number
  close: () => void
  select: (c: Call) => void
  show: (tab: Tab) => void
  mobile: boolean
}
export function Detail({ c, run, calls, now, close, show, select, mobile }: DetailProps) {
  const prev = priorCall(c, calls)
  const [copied, setCopied] = useState(false)
  const closeButton = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    if (mobile) closeButton.current?.focus()
  }, [mobile])
  async function copy() {
    try {
      await navigator.clipboard.writeText(c.id)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1600)
    } catch {
      const element = document.querySelector('.copyId code')
      if (element) window.getSelection()?.selectAllChildren(element)
    }
  }
  return (
    <aside className="detail" aria-label="호출 상세">
      <div className="detailHead">
        <h2>호출 상세</h2>
        <button
          ref={closeButton}
          className="iconButton"
          title="상세 닫기"
          aria-label="상세 닫기"
          onClick={close}
        >
          {mobile ? <ArrowLeft size={18} /> : <X size={18} />}
        </button>
      </div>
      <div className="detailBody">
        <div className="idLine">
          <Status call={c} />
          <button className="copyId" onClick={copy} title="호출 ID 복사">
            <code>{c.id}</code>
            {copied ? <Check size={14} /> : <Clipboard size={14} />}
          </button>
        </div>
        <h3 className="detailTask">{c.task}</h3>
        <div className="subtle taskIds">
          {run.project} · {c.turn} · 작업 시도 {c.attempt}
        </div>
        {c.phase === 'queued' && <WaitReason c={c} run={run} previous={prev} />}
        {c.httpStatus !== undefined && c.httpStatus >= 400 && (
          <div className="waitInfo">
            HTTP {c.httpStatus} ·{' '}
            {c.httpStatus === 429 ? '제공자 요청 한도에 도달했습니다.' : '요청을 처리하지 못했습니다.'}
          </div>
        )}
        <dl className="facts">
          <dt>제공자</dt>
          <dd>{c.provider}</dd>
          <dt>모델</dt>
          <dd>{c.model}</dd>
          <dt>슬롯</dt>
          <dd>{c.slot ?? '—'}</dd>
          <dt>전송 시도</dt>
          <dd>{c.tryNo}차</dd>
        </dl>
        <Timing c={c} now={now} />
        {prev && (
          <button className="textButton prev" onClick={() => select(prev)}>
            이전 호출 · {prev.id}
            <ChevronRight size={14} />
          </button>
        )}
        <div className="pair">
          <button className="standard" onClick={() => show('tasks')}>
            <GitBranch size={15} />
            작업 보기
          </button>
          <button className="standard" onClick={() => show('logs')}>
            <SquareTerminal size={15} />
            로그 보기
          </button>
        </div>
      </div>
    </aside>
  )
}

export function Tasks({ calls, select }: { calls: Call[]; select: (c: Call) => void }) {
  const latest = calls.filter((c) => !calls.some((other) => other.turn === c.turn && other.tryNo > c.tryNo))
  return (
    <div className="alternate">
      <h3>작업별 최근 호출</h3>
      {latest.map((c) => (
        <button className="listRow" key={c.id} onClick={() => select(c)}>
          <GitBranch size={16} />
          <span>
            {c.task}
            <small>
              {c.turn} · 작업 시도 {c.attempt}
            </small>
          </span>
          <Status call={c} />
          <ChevronRight size={16} />
        </button>
      ))}
      {!latest.length && <Empty>이 실행에 기록된 작업이 없습니다.</Empty>}
    </div>
  )
}

export function Logs({
  calls,
  selected,
  select,
}: {
  calls: Call[]
  selected: Call | undefined
  select: (c: Call | undefined) => void
}) {
  const entries = (selected ? [selected] : calls)
    .flatMap((c) => events(c).map((event) => ({ ...event, c })))
    .sort((a, b) => a.at - b.at)
  return (
    <div className="alternate">
      <div className="between">
        <h3>{selected ? selected.task + ' · ' + selected.id : '전체 호출 기록'}</h3>
        {selected && (
          <button className="textButton" onClick={() => select(undefined)}>
            전체 보기
          </button>
        )}
      </div>
      <ol className="logs">
        {entries.map(({ c, name, at }) => (
          <li key={c.id + name}>
            <time>
              {clock(at)}.{String(((at % 1000) + 1000) % 1000).padStart(3, '0')}
            </time>
            <button className="textButton" onClick={() => select(c)}>
              {c.id}
            </button>
            <span>
              {name}
              {name === '첫 토큰 수신'
                ? ' · ' + duration(first(c))
                : name === '전송 실패' && c.httpStatus
                  ? ' · HTTP ' + c.httpStatus
                  : ''}
            </span>
          </li>
        ))}
      </ol>
      {!entries.length && <Empty>기록된 호출 이벤트가 없습니다.</Empty>}
    </div>
  )
}

export function Review({ run, checks, open }: { run: Run; checks: string[]; open: () => void }) {
  return (
    <div className="alternate">
      <div className="between">
        <h3>{run.goal}</h3>
        <button className="textButton" onClick={open}>
          전체 검토 대기
        </button>
      </div>
      {checks.length ? (
        checks.map((title) => (
          <div className="listRow" key={title}>
            <FileText size={16} />
            <span>
              {title}
              <small>검토 대기 · 예시 검사</small>
            </span>
          </div>
        ))
      ) : (
        <Empty>이 실행에 배정된 검토 요청이 없습니다.</Empty>
      )}
      <p className="helpText">
        이 프로토타입에서는 검토 대상만 확인할 수 있습니다. 승인과 로컬 수락은 실행되지 않습니다.
      </p>
    </div>
  )
}
