import { useState } from 'react'
import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  AudioLines,
  ChevronDown,
  CircleCheck,
  CircleDashed,
  CircleX,
  Clock3,
  Hourglass,
  Info,
  ListFilter,
  SearchX,
  Timer,
  X,
} from 'lucide-react'
import { rowId, type Call, type Phase, type Run } from './model'
import { clock, kst, duration, first, group, groupLabels, status, type Group } from '../../monitor'

const icons = {
  stream: AudioLines,
  token: Timer,
  headers: Clock3,
  reserved: CircleDashed,
  queued: Hourglass,
  done: CircleCheck,
  failed: CircleX,
}
export function Status({ call }: { call: Call }) {
  const Icon = icons[call.phase]
  return (
    <span className={'status ' + call.phase}>
      <Icon size={15} />
      {status(call)}
    </span>
  )
}

const stageColors: Record<Phase, string> = {
  stream: 'var(--stream)',
  token: 'var(--stream)',
  headers: 'var(--action)',
  reserved: 'var(--warning)',
  done: 'var(--pass)',
  failed: 'var(--danger)',
  queued: 'var(--warning)',
}

function Trace({ call, now }: { call: Call; now: number }) {
  const left = now - 30000
  const x = (at: number) => Math.max(0, Math.min(100, (at - left) / 300))
  const start = call.sentAt
  return (
    <div className="trace" aria-hidden="true">
      {start !== null && (
        <>
          <i
            style={{
              left: x(start) + '%',
              right: 100 - x(call.endAt ?? now) + '%',
              backgroundColor: stageColors[call.phase],
            }}
          />
          {call.headersAt !== null && call.phase === 'stream' && (
            <i
              style={{
                left: x(start) + '%',
                right: 100 - x(call.headersAt) + '%',
                backgroundColor: stageColors.headers,
              }}
            />
          )}
        </>
      )}
    </div>
  )
}

export function Empty({ children }: { children: React.ReactNode }) {
  return (
    <div className="empty">
      <SearchX size={25} />
      {children}
    </div>
  )
}

type Props<T extends Call> = {
  calls: T[]
  scopeLabel?: string
  footer?: React.ReactNode
  runs: Run[]
  run: Run
  now: number
  filter: Group
  selected: string | null
  across: boolean
  select: (c: T) => void
  change: (f: Group) => void
  expand: () => void
  filterModel: (model: string) => void
}

export function CallTable<T extends Call>({
  scopeLabel,
  footer,
  calls,
  runs,
  run,
  now,
  filter,
  selected,
  across,
  select,
  change,
  expand,
  filterModel,
}: Props<T>) {
  const live = 'wire' in run
  const [model, setModel] = useState('')
  const [sort, setSort] = useState(0)
  const scope = calls.filter((c) => c.runId === run.id)
  const filtered = scope.filter((c) => !model || c.model === model)
  const models = Array.from(new Set(scope.map((c) => c.model)))
  const waiting = filter === 'waiting'
  const all = waiting && across
  const rows = (all ? calls : filtered).filter((c) => group(c) === filter)
  if (waiting) rows.sort((a, b) => a.queuedAt - b.queuedAt)
  else if (sort)
    rows.sort((a, b) => {
      const fa = first(a),
        fb = first(b)
      return fa === null ? Number(fb !== null) : fb === null ? -1 : (fa - fb) * sort
    })
  const SortIcon = sort === 0 ? ArrowUpDown : sort === 1 ? ArrowUp : ArrowDown
  return (
    <>
      <div className="callTools">
        <div role="group" aria-label="호출 상태" className="segments">
          {(Object.keys(groupLabels) as Group[]).map((key) => (
            <button
              key={key}
              aria-pressed={filter === key}
              onClick={() => {
                setModel('')
                change(key)
              }}
            >
              {all && key === 'waiting' ? '전체 대기' : groupLabels[key]}{' '}
              <b>{all && key === 'waiting' ? rows.length : scope.filter((c) => group(c) === key).length}</b>
            </button>
          ))}
        </div>
        {waiting ? (
          <button className="textButton expand" onClick={expand}>
            {across ? '현재 실행만' : '다른 실행도 확인'}
          </button>
        ) : (
          <label className="selectBox model">
            <ListFilter size={16} />
            <span>{model || '모든 모델'}</span>
            <ChevronDown size={14} />
            <select
              aria-label="모델 필터"
              value={model}
              onChange={(e) => {
                setModel(e.target.value)
                filterModel(e.target.value)
              }}
            >
              <option value="">모든 모델</option>
              {models.map((m) => (
                <option key={m}>{m}</option>
              ))}
            </select>
          </label>
        )}
      </div>
      {model && !waiting && (
        <button className="clearModel textButton" onClick={() => setModel('')}>
          {model} 필터 해제
          <X size={14} />
        </button>
      )}
      {waiting && (
        <p className="queryScope">
          {scopeLabel ?? (all ? `실행 ${runs.length}/${runs.length}개 확인` : '선택한 실행')} · 대기{' '}
          {rows.length}건
        </p>
      )}
      <div className="scrollTable">
        <table className={'callTable ' + filter}>
          <thead>
            <tr>
              <th className="tSlot">{waiting ? '대기' : '슬롯'}</th>
              <th className="tTask">작업</th>
              <th className="tModel">모델</th>
              <th className="tPhase">{waiting ? '대기 사유' : '관측 단계'}</th>
              {!waiting && (
                <th className="tTrace">
                  {live ? (
                    '전송 시도'
                  ) : (
                    <span title="현재 시각까지 최근 30초 동안 전송이 관측된 구간">
                      최근 30초 <Info size={13} />
                    </span>
                  )}
                </th>
              )}
              <th
                className="tTime"
                aria-sort={waiting || !sort ? undefined : sort > 0 ? 'ascending' : 'descending'}
              >
                {waiting ? (
                  '재개 가능'
                ) : (
                  <button onClick={() => setSort(sort === 1 ? -1 : sort === -1 ? 0 : 1)}>
                    첫 토큰 <SortIcon size={13} />
                  </button>
                )}
              </th>
            </tr>
          </thead>
          <tbody>
            {rows.map((c) => (
              <tr
                key={rowId(c)}
                className={selected === rowId(c) ? 'selected' : ''}
                onClick={() => select(c)}
              >
                <td className="tSlot">
                  {waiting ? duration(now < c.queuedAt ? null : now - c.queuedAt) : (c.slot ?? '—')}
                </td>
                <td className="tTask">
                  <button
                    aria-current={selected === rowId(c) || undefined}
                    onClick={(e) => {
                      e.stopPropagation()
                      select(c)
                    }}
                    title={c.task}
                  >
                    <span>{c.task}</span>
                    {all && (
                      <small>
                        {runs.find((r) => r.id === c.runId)?.project} · {c.runId}
                      </small>
                    )}
                  </button>
                </td>
                <td className="tModel" title={c.model}>
                  {c.model}
                </td>
                <td className="tPhase">
                  <Status call={c} />
                </td>
                {!waiting && (
                  <td className="tTrace">{live ? c.tryNo + '차' : <Trace call={c} now={now} />}</td>
                )}
                <td className="tTime">
                  {waiting
                    ? c.notBefore !== undefined
                      ? (live ? kst : clock)(c.notBefore)
                      : '—'
                    : duration(first(c))}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {!rows.length && (
          <Empty>
            {model
              ? '이 모델에 해당하는 호출이 없습니다.'
              : waiting
                ? '이 범위에 대기 중인 모델 요청이 없습니다.'
                : filter === 'active'
                  ? '현재 진행 중인 호출이 없습니다.'
                  : '종료된 호출이 없습니다.'}
            {model ? (
              <button className="textButton" onClick={() => setModel('')}>
                필터 해제
              </button>
            ) : (
              !waiting && (
                <button
                  className="textButton"
                  onClick={() => change(filter === 'active' ? 'ended' : 'active')}
                >
                  {filter === 'active' ? '종료 기록 보기' : '진행 중 보기'}
                </button>
              )
            )}
          </Empty>
        )}
        {footer}
      </div>
    </>
  )
}
