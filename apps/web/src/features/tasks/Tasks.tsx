import { label } from '../labels'
import { useState } from 'react'
import type { Client } from '../../api/client'
import { pages } from '../../api/client'
import type { Attempt, RunDetail, Task } from '../../api/generated'
import { useRead } from '../../api/hooks'
import { ReadError } from '../runs/Panel'
import { Actions, type Controls } from './actions'

export type Draft = { run: string; task: string; prompt: string; text: string }
export type Selection = {
  client: Client
  version: number
  selected?: string
  attempt?: string
  select: (task: string, attempt?: string) => void
}
export function TaskPicker({
  client,
  version,
  detail,
  selected,
  attempt,
  select,
}: Selection & { detail: RunDetail }) {
  const task = detail.tasks.find((t) => t.task_id === selected) ?? detail.tasks[0]
  const read = useRead(task?.task_id, version, (signal) =>
    pages<Attempt>(client, 'tasks/' + task?.task_id + '/attempts', signal),
  )
  const current = attempt ?? task?.current_attempt_id
  if (!task) return <p>배정된 작업이 없습니다.</p>
  return (
    <>
      <div className="pick">
        <label>
          작업
          <select value={task.task_id} onChange={(e) => select(e.target.value)}>
            {detail.tasks.map((t) => (
              <option key={t.task_id} value={t.task_id}>
                {t.goal}
              </option>
            ))}
          </select>
        </label>
        <label>
          작업 시도
          <select
            value={current ?? ''}
            onChange={(e) => select(task.task_id, e.target.value)}
            disabled={!read.data?.items.length}
          >
            {!current && <option value="">시도 선택</option>}
            {read.data?.items.map((a) => (
              <option key={a.attempt_id} value={a.attempt_id}>
                {a.generation}차 · {label(a.state)}
              </option>
            ))}
          </select>
        </label>
      </div>
      <ReadError read={read} />
    </>
  )
}

function Questions({
  detail,
  commands,
  enabled,
  drafts,
  task,
}: Controls & { drafts: Map<string, Draft>; task: Task }) {
  const [, update] = useState(0)
  const run = detail.run.run_id
  const live = new Set<string>()
  return (
    <>
      {detail.pending_inputs
        .filter((q) => q.task_id === task.task_id)
        .map((q) => {
          const key = [run, q.task_id, q.input_id, task.generation].join(':')
          live.add(key)
          const text = drafts.get(key)?.text ?? ''
          return (
            <div key={key} className="question">
              <label>
                {q.prompt}
                <textarea
                  rows={4}
                  value={text}
                  maxLength={16384}
                  onChange={(e) => {
                    drafts.set(key, { run, task: q.task_id, prompt: q.prompt, text: e.target.value })
                    update((n) => n + 1)
                  }}
                />
              </label>
              <button
                className="primary"
                disabled={!enabled || !text.trim() || !detail.allowed_actions.includes('provide_input')}
                onClick={() =>
                  void commands
                    .submit({
                      run,
                      body: {
                        command_id: crypto.randomUUID(),
                        type: 'provide_input',
                        input_id: q.input_id,
                        task_id: q.task_id,
                        text,
                        expected_revision: detail.run.revision,
                      },
                    })
                    .then((receipt) => {
                      if (receipt) drafts.delete(key)
                    })
                }
              >
                답변 보내기
              </button>
            </div>
          )
        })}
      {[...drafts]
        .filter(([k, d]) => d.run === run && d.task === task.task_id && d.text && !live.has(k))
        .map(([k, d]) => (
          <details key={k}>
            <summary>이전 질문 초안 · 읽기 전용</summary>
            <p>{d.prompt}</p>
            <pre>{d.text}</pre>
          </details>
        ))}
    </>
  )
}

// Build layers from the same edges used by the accessible dependency list.
function layers(tasks: Task[]) {
  const done = new Set<string>()
  const columns: Task[][] = []
  while (done.size < tasks.length) {
    const next = tasks.filter((t) => !done.has(t.task_id) && t.parent_ids.every((id) => done.has(id)))
    if (!next.length) return [tasks]
    columns.push(next)
    next.forEach((t) => done.add(t.task_id))
  }
  return columns
}

export function Tasks(
  props: Controls &
    Selection & { drafts: Map<string, Draft>; logs: (task: string, attempt?: string) => void },
) {
  const { detail, selected, attempt, select, logs } = props
  const { tasks, pending_inputs } = detail
  const [list, toggle] = useState(tasks.length > 24 || matchMedia('(width < 640px)').matches)
  const task = tasks.find((t) => t.task_id === selected) ?? tasks[0]
  if (!task) return <p className="empty">배정된 작업이 없습니다.</p>
  const parents = tasks.filter((t) => task.parent_ids.includes(t.task_id))
  const children = tasks.filter((t) => t.parent_ids.includes(task.task_id))
  const related = [...parents, ...children]
  const current = attempt ?? task.current_attempt_id
  return (
    <div className="alternate">
      <div className="between">
        <h3>작업 관계 · {tasks.length}개</h3>
        <button className="textButton" onClick={() => toggle(!list)}>
          {list ? '그래프 보기' : '목록 보기'}
        </button>
      </div>
      <TaskPicker {...props} />
      <div className="taskFocus">
        <h3>{task.goal}</h3>
        <p>
          {label(task.role)} · {label(task.state)} · {task.task_id}
        </p>
        <p className="subtle">
          선행 {parents.map((t) => t.goal).join(', ') || '없음'} · 후속{' '}
          {children.map((t) => t.goal).join(', ') || '없음'}
        </p>
        <div className="pick">
          {current && (
            <button className="standard" onClick={() => logs(task.task_id, current)}>
              로그 보기
            </button>
          )}
          {current === task.current_attempt_id ? (
            <Actions {...props} task={task} />
          ) : (
            <button className="textButton" onClick={() => select(task.task_id)}>
              현재 시도 보기
            </button>
          )}
        </div>
        <Questions {...props} task={task} />
      </div>
      <div className={'dag' + (list ? ' list' : '')} aria-label={list ? '작업 목록' : '작업 의존 관계'}>
        {(list ? [tasks] : layers(tasks)).map((layer, i) => (
          <div key={i}>
            {layer.map((t) => (
              <button
                key={t.task_id}
                className={'listRow' + (related.includes(t) ? ' related' : '')}
                aria-current={task.task_id === t.task_id || undefined}
                onClick={() => select(t.task_id)}
              >
                <span>
                  {t.goal}
                  <small>
                    {label(t.role)} · {label(t.state)} · {t.generation}차{' '}
                    {pending_inputs.some((q) => q.task_id === t.task_id) && ' · 답변 필요'}
                    {!!t.parent_ids.length && (
                      <span>
                        {' '}
                        · 선행{' '}
                        {tasks
                          .filter((x) => t.parent_ids.includes(x.task_id))
                          .map((x) => x.goal)
                          .join(', ')}
                      </span>
                    )}
                  </small>
                </span>
              </button>
            ))}
          </div>
        ))}
      </div>
    </div>
  )
}
