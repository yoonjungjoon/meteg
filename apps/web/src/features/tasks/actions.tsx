import { useState } from 'react'
import type { Command, RunDetail, Task } from '../../api/generated'
import { money } from '../../api/values'
import type { Commands } from '../../api/hooks'
import { Panel } from '../runs/Panel'

export function descendants(tasks: Task[], id: string) {
  const affected = new Set([id])
  for (const parent of affected) {
    tasks.filter((t) => t.parent_ids.includes(parent)).forEach((t) => affected.add(t.task_id))
  }
  affected.delete(id)
  return tasks.filter((t) => affected.has(t.task_id))
}

export type Controls = { detail: RunDetail; commands: Commands; enabled: boolean }

export function Actions({
  detail,
  commands,
  enabled,
  task,
  onlyCancel = false,
}: Controls & { task?: Task; onlyCancel?: boolean }) {
  const [action, confirm] = useState<Command>()
  const { run, tasks } = detail
  function prepare(retry: boolean) {
    const common = { command_id: crypto.randomUUID(), expected_revision: run.revision }
    if (!task) return confirm({ ...common, type: 'cancel', scope: 'run' })
    const target = {
      ...common,
      task_id: task.task_id,
      expected_attempt_id: task.current_attempt_id,
      expected_generation: task.generation,
    }
    confirm(retry ? { ...target, type: 'retry_task' } : { ...target, type: 'cancel', scope: 'task' })
  }
  const retry = action?.type === 'retry_task'
  const permitted = task
    ? task.allowed_actions.includes(retry ? 'retry_task' : 'cancel')
    : detail.allowed_actions.includes('cancel')
  const same =
    permitted &&
    action &&
    action.expected_revision === run.revision &&
    (!task ||
      ('task_id' in action &&
        task.task_id === action.task_id &&
        'expected_generation' in action &&
        task.current_attempt_id === action.expected_attempt_id &&
        task.generation === action.expected_generation))
  const dependents = task && action ? descendants(tasks, task.task_id) : []
  const locked = !enabled || commands.locked
  const label = task ? '이 작업 중지' : '실행 전체 취소'
  return (
    <>
      {(task ?? detail).allowed_actions.includes('cancel') && (
        <button className="textButton danger" disabled={locked} onClick={() => prepare(false)}>
          {label}
        </button>
      )}
      {task && !onlyCancel && task.allowed_actions.includes('retry_task') && (
        <button className="standard" disabled={locked} onClick={() => prepare(true)}>
          작업 재배정
        </button>
      )}
      {action && (
        <Panel title={retry ? '작업 재배정' : label} close={() => confirm(undefined)}>
          <p>
            {task?.goal ?? run.goal} · {run.run_id}
          </p>
          {task ? (
            <>
              <p>
                시도 {task.generation} · {task.current_attempt_id ?? '아직 배정되지 않음'}
              </p>
              <p>
                후속 작업 {dependents.length}개가 영향을 받습니다. {dependents.map((t) => t.goal).join(', ')}
              </p>
              {retry && <p>다른 독립 작업의 결과는 보존합니다. 재실행 시 비용이 추가될 수 있습니다.</p>}
            </>
          ) : (
            <p>
              대상 작업 {tasks.filter((t) => t.allowed_actions.includes('cancel')).length}개 · 확정{' '}
              {money(run.costs.spent_micro_usd)} · 미확정 {money(run.costs.uncertain_micro_usd)}
            </p>
          )}
          {!same && <p className="warn">작업이 변경됐습니다. 현재 대상을 다시 확인하세요.</p>}
          <div className="dialogActions">
            <button className="standard" onClick={() => confirm(undefined)}>
              돌아가기
            </button>
            <button
              className="primary"
              disabled={locked || !same}
              onClick={() => {
                confirm(undefined)
                void commands.submit({ run: run.run_id, body: action })
              }}
            >
              {retry ? '재배정 요청' : '중지 요청'}
            </button>
          </div>
        </Panel>
      )}
    </>
  )
}
