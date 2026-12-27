import { label } from '../labels'
import { memo, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { describe, type Client } from '../../api/client'
import type { AttemptDetail, LogPage, RunDetail } from '../../api/generated'
import { useRead } from '../../api/hooks'
import { TaskPicker, type Selection } from '../tasks/Tasks'
import { ReadError } from '../runs/Panel'
import { kst } from '../../monitor'

const Chunk = memo(function Chunk({ rows, search }: { rows: LogPage['items']; search: string }) {
  return (
    <>
      {rows
        .filter((row) => row.text.includes(search))
        .map((row) => (
          <pre key={row.attempt_seq}>
            <time>
              {kst(Number(row.created_ms))} · {row.attempt_seq}
            </time>{' '}
            {row.text}
          </pre>
        ))}
    </>
  )
})
export type LogView = {
  chunks: LogPage['items'][]
  after: string
  top: number
  follow: boolean
  added: number
}

type LogProps = { id: string; client: Client; version: number; sequence: number; views: Map<string, LogView> }
function Output({ id, client, version, sequence, views }: LogProps) {
  const info = useRead(id, version, (signal) => client.get<AttemptDetail>('attempts/' + id, signal))
  const [view] = useState<LogView>(
    () => views.get(id) ?? { chunks: [], after: '0', top: 0, follow: true, added: 0 },
  )
  const [, paint] = useState(0)
  const [error, fail] = useState('')
  const [retry, restart] = useState(0)
  const [search, filter] = useState('')
  const viewport = useRef<HTMLDivElement>(null)
  const wake = useRef<() => void>(() => {})
  useEffect(() => {
    views.set(id, view)
    const c = new AbortController()
    let busy = false,
      again = false
    async function read() {
      if (busy) {
        again = true
        return
      }
      busy = true
      fail('')
      try {
        do {
          again = false
          const page = await client.get<LogPage>(
            'attempts/' + id + '/log?limit=100&after=' + view.after,
            c.signal,
          )
          if (c.signal.aborted) return
          if (page.attempt_id !== id || (page.has_more && BigInt(page.next_after) <= BigInt(view.after)))
            throw Error()
          const incoming = page.items.filter((row) => BigInt(row.attempt_seq) > BigInt(view.after))
          if (!window.getSelection()?.isCollapsed) view.follow = false
          if (!view.follow) view.added += incoming.length
          if (incoming.length) view.chunks.push(incoming)
          view.after = page.next_after
          again ||= page.has_more
          if (incoming.length) paint((n) => n + 1)
        } while (again)
      } catch (e) {
        if (!c.signal.aborted) fail(describe(e))
      } finally {
        busy = false
      }
    }
    wake.current = read
    return () => c.abort()
  }, [client, id, retry, view, views])
  useEffect(() => {
    wake.current()
  }, [sequence, retry])
  useLayoutEffect(() => {
    const box = viewport.current!
    box.scrollTop = view.follow ? box.scrollHeight : view.top
  }, [view, view.chunks.length])
  const detail = info.data
  return (
    <>
      <ReadError read={info} />
      {detail && (
        <details>
          <summary>
            {label(detail.attempt.state)} ·{' '}
            {detail.attempt.ended_ms ? kst(Number(detail.attempt.ended_ms)) + ' 종료' : '종료 시각 —'} · 도구{' '}
            {detail.tools.length}개 · 작업 공간 {detail.workspaces.length}개
          </summary>
          <p>
            {id} · 세션 {detail.session_ids.join(', ') || '—'}
          </p>
          {detail.workspaces.map((w) => (
            <p key={w.workspace_id}>
              {w.workspace_id} · {label(w.mode)} · {label(w.state)}
            </p>
          ))}
          {detail.tools.map((t) => (
            <p key={t.tool_execution_id}>
              {t.tool_name} · {label(t.state)} · 종료 코드 {t.exit_code ?? '—'} · 결과 {t.result_id ?? '—'}
            </p>
          ))}
          <p>제출 {detail.submission_artifact_id ?? '—'}</p>
        </details>
      )}
      <div className="pick">
        <input
          type="search"
          value={search}
          aria-label="불러온 로그 검색"
          placeholder="불러온 로그 검색"
          onChange={(e) => filter(e.target.value)}
        />
        <button
          className="textButton"
          onClick={() => {
            filter('')
            view.follow = true
            view.added = 0
            paint((n) => n + 1)
            requestAnimationFrame(() => {
              if (viewport.current) viewport.current.scrollTop = viewport.current.scrollHeight
            })
          }}
        >
          {view.added ? '새 로그 ' + view.added + '건 · ' : ''}마지막으로 이동
        </button>
      </div>
      {error && (
        <p className="warn">
          {error} <button onClick={() => restart((n) => n + 1)}>다시 조회</button>
        </p>
      )}
      <div
        className="logView"
        tabIndex={0}
        aria-label="시도별 로그"
        ref={viewport}
        onScroll={(e) => {
          const box = e.currentTarget
          view.top = box.scrollTop
          view.follow = box.scrollTop + box.clientHeight >= box.scrollHeight - 2 && !search
          if (view.follow && view.added) {
            view.added = 0
            paint((n) => n + 1)
          }
        }}
      >
        {view.chunks.map((rows) => (
          <Chunk key={rows[0].attempt_seq} rows={rows} search={search} />
        ))}
        {!view.chunks.length && <p>아직 수신한 로그가 없습니다.</p>}
      </div>
    </>
  )
}
export function Logs(
  props: Selection & { detail: RunDetail; logVersion: (id: string) => number; views: Map<string, LogView> },
) {
  const tasks = props.detail.tasks
  const task = tasks.find((t) => t.task_id === props.selected) ?? tasks[0]
  const id = props.attempt ?? task?.current_attempt_id
  return (
    <div className="alternate">
      <TaskPicker {...props} />
      {id ? (
        <Output key={id} {...props} id={id} sequence={props.logVersion('log:' + id)} />
      ) : (
        <p>로그를 확인할 시도를 선택하세요.</p>
      )}
    </div>
  )
}
