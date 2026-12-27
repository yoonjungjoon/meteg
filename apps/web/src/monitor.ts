import type { Call, Phase } from './features/activity/model'
import { latency } from './api/values'
import type { Scenario } from './simulation'

export type Frame = {
  target: number
  occupied: number
  sending: number
  streaming: number
  queued: number | bigint
  now: number
}
export type Group = 'active' | 'waiting' | 'ended'
export type Tab = 'calls' | 'tasks' | 'logs' | 'review'

export const scenarios: Record<Scenario, string> = {
  A: '전송 없음',
  B: '전체 점유',
  C: '16건 동시 응답',
  D: '빈자리와 대기',
  E: '목표 축소 중',
  F: '목표 8건 도달',
}

export const groupLabels = { active: '진행 중', waiting: '대기', ended: '종료' }

export function group(c: Call): Group {
  if (c.phase === 'queued') return 'waiting'
  if (c.phase === 'done' || c.phase === 'failed') return 'ended'
  return 'active'
}

const phases: Record<Phase, string> = {
  stream: '응답 수신 중',
  token: '첫 토큰 대기',
  headers: '헤더 대기',
  reserved: '전송 준비',
  queued: '사유 미확인',
  done: '완료',
  failed: '실패',
}
export function status(c: Call) {
  const wire = c.wire
  if (wire?.state === 'in_flight' && wire.sent_ns === null) return '송신 미확인'
  if (wire?.state === 'cancelled') return '취소됨'
  if (wire?.state === 'interrupted') return '중단됨'
  if (wire?.state === 'unknown' || wire?.reason === 'transport_unknown') return '실행 미확인'
  if (c.phase === 'queued') {
    if (c.reason === 'rate_limited') return '제공자 한도'
    if (c.reason === 'capacity' || c.reason === 'target_full') return '빈자리 대기'
    if (c.reason === 'retry_delay') return '재개 대기'
    if (c.reason === 'input_tpm') return '입력 토큰 한도'
    if (c.reason === 'output_tpm') return '출력 토큰 한도'
    if (c.reason === 'rpm_limit') return '분당 요청 한도'
    if (c.reason === 'concurrency_limit') return '동시 전송 한도'
    if (c.reason === 'budget_reserved') return '예산 예약 중'
    if (c.reason === 'budget_exhausted') return '예산 부족'
  }
  return phases[c.phase]
}

export function clock(ms: number) {
  return new Date(ms + 43_200_000).toISOString().slice(11, 19)
}

export function kst(ms: number) {
  if (!Number.isSafeInteger(ms) || ms < 0 || ms > 8640000000000000) return '—'
  return new Date((ms % 86_400_000) + 32_400_000).toISOString().slice(11, 19)
}

export function duration(ms: number | null) {
  if (ms === null) return '—'
  return ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)}초`
}

export function first(c: Call) {
  if (c.wire) return latency(c.wire.sent_ns, c.wire.first_token_ns)
  return c.firstAt !== null && c.sentAt !== null ? c.firstAt - c.sentAt : null
}

export function explain({ target, occupied, queued }: Frame) {
  if (occupied > target)
    return `목표를 ${target}자리로 줄이는 중입니다. 점유가 ${target - 1}자리 이하가 되면 다시 전송할 수 있습니다.`
  if (queued && occupied === target)
    return `목표 ${target}자리 모두 점유 중입니다. 모델 요청 ${queued}건이 대기하고 있습니다.`
  if (queued)
    return `목표까지 ${target - occupied}자리가 남아 있지만 요청 ${queued}건이 대기 중입니다. 실행별 사유를 확인하세요.`
  if (occupied) return '대기 중인 모델 요청이 없습니다.'
  return '현재 전송 중인 모델 요청이 없습니다.'
}

// All times in a frame use the same synthetic clock. The service must group events by epoch.
export function events(c: Call) {
  return [
    { name: '대기열 진입', at: c.queuedAt },
    { name: '전송 시작', at: c.sentAt },
    { name: '헤더 수신', at: c.headersAt },
    { name: '첫 토큰 수신', at: c.firstAt },
    { name: c.phase === 'failed' ? '전송 실패' : '응답 종료', at: c.endAt },
  ].filter((e): e is { name: string; at: number } => e.at !== null)
}
