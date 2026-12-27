import type { Call as ModelCall, RunSummary, Task } from '../../api/generated'
import type { Call as Sample, Run as SampleRun } from '../../simulation'

export type Call = Omit<Sample, 'tryNo' | 'attempt' | 'reason'> & {
  tryNo: number | string
  attempt: number | string
  reason?: string
  wire?: ModelCall
}
export type Run = SampleRun | { id: string; project: string; goal: string; wire: RunSummary }
export type Phase = Call['phase']
export function phaseOf(c: ModelCall): Phase {
  switch (c.state) {
    case 'succeeded':
      return 'done'
    case 'cancelled':
    case 'interrupted':
    case 'unknown':
    case 'failed':
      return 'failed'
    case 'queued':
      return 'queued'
    case 'reserved':
      return 'reserved'
    case 'in_flight':
      return c.sent_ns === null
        ? 'reserved'
        : c.first_token_ns !== null
          ? 'stream'
          : c.headers_ns !== null
            ? 'token'
            : 'headers'
  }
}
export function toRow(c: ModelCall, tasks: Task[]): Call {
  const task = tasks.find((t) => t.task_id === c.task_id)
  return {
    id: c.call_id,
    runId: c.run_id,
    task: task?.goal ?? c.task_id,
    model: c.model,
    provider: c.provider,
    slot: c.slot,
    phase: phaseOf(c),
    turn: c.turn_id,
    attempt: task?.current_attempt_id === c.attempt_id ? task.generation : c.attempt_id,
    tryNo: c.try_no,
    reason: c.reason ?? undefined,
    wire: c,
    queuedAt: Number(c.queued_ms),
    notBefore: BigInt(c.not_before_ms) > BigInt(c.queued_ms) ? Number(c.not_before_ms) : undefined,
    sentAt: null,
    headersAt: null,
    firstAt: null,
    endAt: null,
    httpStatus: c.http_status ?? undefined,
  }
}
export function rowId(c: Call) {
  return c.wire ? c.runId + ':' + c.id : c.id
}
export function priorCall<T extends Call>(c: T, calls: T[]) {
  return calls.find(
    (p) => p.runId === c.runId && c.turn === p.turn && BigInt(p.tryNo) + 1n === BigInt(c.tryNo),
  )
}
