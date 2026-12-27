import assert from 'node:assert/strict'
import test from 'node:test'
import { DURATION, runs, sample } from '../src/simulation.ts'

// UI/UX §10.1: target, occupied, sending, streaming, queued.
const expected = {
  A: [16, 0, 0, 0, 0],
  B: [16, 16, 15, 13, 1],
  C: [16, 16, 16, 16, 1],
  D: [16, 12, 10, 8, 3],
  E: [8, 12, 12, 9, 2],
  F: [8, 8, 8, 6, 1],
}

test('the six opening samples match the acceptance scenarios', () => {
  for (const [scenario, counts] of Object.entries(expected)) {
    const { calls, target, occupied, sending, streaming, queued, now } = sample(scenario, 0)
    assert.equal(now, 30_000)
    assert.deepEqual([target, occupied, sending, streaming, queued], counts, scenario)
    const selected = calls.filter((call) => call.runId === runs[0].id)
    assert.ok(selected.some((call) => call.phase === (scenario === 'A' ? 'done' : 'queued')))
  }
})

test('B shows distinct send stages and call-28 latencies relative to send', () => {
  const { calls } = sample('B', 0)
  const active = calls.filter((call) => call.runId === 'run-42' && call.slot !== null)
  const [csv] = active
  assert.equal(csv.id, 'call-28')
  assert.equal(csv.slot, 5)
  assert.equal(csv.headersAt - csv.sentAt, 50)
  assert.equal(csv.firstAt - csv.sentAt, 200)
  assert.ok(active.length >= 8)
  for (const phase of ['stream', 'token', 'headers', 'reserved']) {
    assert.ok(active.some((call) => call.phase === phase))
  }
})

test('C admits the seventeenth request only after the first slot is released', () => {
  const waiting = sample('C', 0).calls.find((call) => call.phase === 'queued')
  const phaseAt = (elapsed) => sample('C', elapsed).calls.find((call) => call.id === waiting.id).phase
  assert.equal(phaseAt(2_999), 'queued')
  assert.equal(sample('C', 3_000).occupied, 15)
  assert.equal(phaseAt(3_000), 'queued')
  assert.equal(phaseAt(3_600), 'reserved')
  assert.equal(phaseAt(4_350), 'headers')
  assert.equal(phaseAt(4_770), 'token')
  assert.equal(phaseAt(5_910), 'stream')
  assert.equal(phaseAt(15_100), 'done')
})

test('D distinguishes a verified retry, an exhausted budget and an unknown cause', () => {
  const { calls, now } = sample('D', 0)
  const waiting = calls.filter((call) => call.phase === 'queued')
  const retry = waiting.find((call) => call.reason === 'rate_limited')
  const previous = calls.find((call) => call.turn === retry.turn && call.tryNo === retry.tryNo - 1)
  assert.equal(previous.httpStatus, 429)
  assert.equal(previous.phase, 'failed')
  assert.equal(previous.runId, retry.runId)
  assert.equal(previous.attempt, retry.attempt)
  assert.ok(previous.endAt <= retry.queuedAt && retry.notBefore > now)
  const whenEligible = sample('D', retry.notBefore - now)
  assert.equal(whenEligible.calls.find((call) => call.id === retry.id).phase, 'queued')
  const budget = waiting.find((call) => call.reason === 'budget_exhausted')
  const run = runs.find((run) => run.id === budget.runId)
  assert.equal(run.spent + run.held, run.budget)
  assert.ok(waiting.some((call) => call.reason === undefined))
})

const phases = ['queued', 'reserved', 'headers', 'token', 'stream', 'done', 'failed']

test('replay preserves call history and capacity throughout all six timelines', () => {
  for (const scenario of Object.keys(expected)) {
    const start = sample(scenario, 0)
    let previous = start
    for (let elapsed = 25; elapsed <= DURATION; elapsed += 25) {
      const frame = sample(scenario, elapsed)
      const { calls, now, occupied, sending, streaming, queued } = frame
      assert.equal(now, start.now + elapsed)
      assert.equal(frame.target, start.target)
      assert.ok(0 <= streaming && streaming <= sending && sending <= occupied && occupied <= 16)
      const slots = calls.filter((call) => call.slot !== null).map((call) => call.slot)
      assert.equal(slots.length, occupied)
      assert.equal(new Set(slots).size, occupied)
      assert.ok(slots.every((slot) => Number.isInteger(slot) && slot >= 1 && slot <= 16))
      assert.equal(queued, calls.filter((call) => call.phase === 'queued').length)
      assert.equal(
        sending,
        calls.filter((call) => ['headers', 'token', 'stream'].includes(call.phase)).length,
      )
      assert.equal(streaming, calls.filter((call) => ['token', 'stream'].includes(call.phase)).length)
      const byId = new Map(calls.map((call) => [call.id, call]))
      assert.equal(byId.size, calls.length)
      for (const call of calls) {
        const times = [call.queuedAt, call.sentAt, call.headersAt, call.firstAt, call.endAt].filter(
          (t) => t !== null,
        )
        assert.ok(times.every((t, i) => t <= now && (!i || t >= times[i - 1])))
        assert.equal(call.slot !== null, !['queued', 'done', 'failed'].includes(call.phase))
        assert.equal(call.endAt !== null, ['done', 'failed'].includes(call.phase))
      }
      for (const old of previous.calls) {
        const call = byId.get(old.id)
        assert.ok(call && phases.indexOf(call.phase) >= phases.indexOf(old.phase))
        if (old.slot !== null && call.slot !== null) assert.equal(call.slot, old.slot)
        if (old.phase === 'queued' && call.slot !== null) assert.ok(previous.occupied < frame.target)
        if (old.endAt !== null) assert.deepEqual(call, old)
      }
      previous = frame
    }
    assert.ok(
      previous.calls.filter((c) => c.phase === 'done').length >
        start.calls.filter((c) => c.phase === 'done').length,
    )
    assert.deepEqual(sample(scenario, 0), start)
    assert.deepEqual(sample(scenario, DURATION), previous)
  }
})
