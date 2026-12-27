import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Client } from '../src/api/client.ts'
import { applyFrame, decimal, frames, Reset, validCapacity } from '../src/api/events.ts'
import { balance, latency, micros, money } from '../src/api/values.ts'
import { phaseOf, priorCall } from '../src/features/activity/model.ts'

const capacity = {
  epoch_id: 'epoch',
  observed_ms: '12345',
  occupied: 12,
  sending: 11,
  streaming: 9,
  queued: '2',
  target: 8,
  hard_limit: 16,
}
test('SSE handles split UTF-8 and CRLF, multi-line data, heartbeat and unterminated dispatch', async () => {
  const input =
    ': keepalive\r\nid: 11\r\nevent: change\r\ndata: {"one":"실행",\r\ndata: "two":2}\r\n\r\nevent: capacity\ndata: {}\n\ndata: unfinished'
  const encoded = new TextEncoder().encode(input)
  for (const width of [1, 7, encoded.length]) {
    const stream = new ReadableStream({
      start(c) {
        for (let i = 0; i < encoded.length; i += width) c.enqueue(encoded.slice(i, i + width))
        c.close()
      },
    })
    let ticks = 0
    const messages = await Array.fromAsync(frames(stream, () => ticks++))
    assert.equal(ticks, Math.ceil(encoded.length / width))
    assert.deepEqual(messages, [
      { event: 'change', id: '11', data: '{"one":"실행",\n"two":2}' },
      { event: 'capacity', id: '', data: '{}' },
    ])
  }
})

test('durable cursor advances only after registering invalidation, accepting gaps and equal revisions', () => {
  let cursor = '9007199254740992'
  const seen = []
  const observer = {
    capacity: (c) => seen.push(c.target),
    invalidate: (c) => seen.push([cursor, c.event_id]),
  }
  for (const id of ['9007199254740993', '9007199254740993', '9007199254740996']) {
    cursor = applyFrame(
      { event: 'change', id, data: JSON.stringify({ event_id: id, revision: '7' }) },
      cursor,
      observer,
    )
  }
  assert.equal(
    applyFrame({ event: 'capacity', id: '', data: JSON.stringify(capacity) }, cursor, observer),
    cursor,
  )
  assert.deepEqual(seen, [
    ['9007199254740992', '9007199254740993'],
    ['9007199254740993', '9007199254740996'],
    8,
  ])
  assert.throws(() => applyFrame({ event: 'reset_required' }, cursor, observer), Reset)
  assert.throws(
    () => applyFrame({ event: 'change', id: '12', data: '{"event_id":"13"}' }, cursor, observer),
    Reset,
  )
  for (const bad of [
    { target: 0 },
    { target: 17 },
    { occupied: 17 },
    { sending: 13 },
    { streaming: 12 },
    { queued: 3 },
    { observed_ms: '1.4' },
  ]) {
    assert.equal(validCapacity({ ...capacity, ...bad }), false)
  }
})

test('exact micro-USD, U63 versions, nested uncertain spend and nanosecond timing', () => {
  assert.equal(micros('9223372036854.775807'), '9223372036854775807')
  for (const value of ['9223372036854.775808', '2.1234567', '1e2', '-1', '-0', '', '0x1'])
    assert.equal(micros(value), null)
  for (const value of ['001', 1, '-1', null, '9223372036854775808']) assert.equal(decimal(value), false)
  assert.equal(micros('0'), '0')
  assert.equal(money(micros('0.000001')), '$0.000001')
  const costs = {
    budget_micro_usd: '2500000',
    spent_micro_usd: '800000',
    held_micro_usd: '200000',
    uncertain_micro_usd: '50000',
  }
  assert.equal(money(balance(costs).available, true), '$1.50')
  assert.deepEqual(balance({ ...costs, spent_micro_usd: '2400000' }), { available: 0n, overrun: 100000n })
  assert.equal(latency('9007199254740993', '9007199454740993'), 200)
  assert.equal(latency('2', null), null)
})

test('closed calls take precedence over token timestamps; previous 429 is scoped to one run and turn', () => {
  assert.equal(phaseOf({ state: 'interrupted', first_token_ns: '1' }), 'failed')
  assert.equal(phaseOf({ state: 'in_flight', sent_ns: null }), 'reserved')
  const target = { runId: 'r', turn: 't', tryNo: '9007199254740993' }
  const before = { ...target, tryNo: '9007199254740992', httpStatus: 429 }
  const others = [
    { ...before, runId: 's' },
    { ...before, turn: 'x' },
    { ...before, tryNo: '1' },
  ]
  assert.equal(priorCall(target, others), undefined)
  assert.equal(priorCall(target, [...others, before]), before)
})

test('one code per window, no credential in URL, session and CSRF headers, Last-Event-ID on reconnect', async (t) => {
  const requests = []
  const client = new Client(() => assert.fail())
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    requests.push([url, options])
    return Response.json({ session_token: 'SESSION', csrf_token: 'CSRF', permissions: ['read', 'run'] })
  })
  await client.connect('ONE_TIME')
  await client.get('snapshot')
  const c = new AbortController()
  await client.events('7', c.signal, false)
  await client.events('8', c.signal, true)
  const mutation = { run: 'run1', body: { command_id: 'abc', expected_revision: '7' } }
  await client.send(mutation)
  await client.send(mutation)
  await client.logout()
  assert.equal(requests[0][1].headers.has('X-Meteg-Session'), false)
  for (const [url, options] of requests.slice(1)) {
    assert.doesNotMatch(url, /ONE_TIME|SESSION|CSRF/)
    assert.equal(options.headers.get('X-Meteg-Session'), 'SESSION')
    assert.equal(options.headers.get('X-CSRF-Token'), options.method === 'POST' ? 'CSRF' : null)
    assert.equal(options.credentials, 'omit')
    assert.equal(options.redirect, 'error')
  }
  assert.equal(requests[2][1].headers.has('Last-Event-ID'), false)
  assert.equal(requests[3][1].headers.get('Last-Event-ID'), '8')
  assert.equal(requests[4][1].body, requests[5][1].body)
  client.close()
  assert.deepEqual(client.permissions, [])
})
