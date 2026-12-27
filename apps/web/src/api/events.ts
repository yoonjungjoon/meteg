import type { Capacity, Change, Snapshot } from './generated'
import type { Client } from './client'

export function decimal(value: unknown): value is string {
  return (
    typeof value === 'string' && /^(0|[1-9]\d{0,18})$/.test(value) && BigInt(value) <= 9223372036854775807n
  )
}
export function validCapacity(c: Capacity) {
  return (
    c.hard_limit === 16 &&
    [c.target, c.occupied, c.sending, c.streaming].every(Number.isInteger) &&
    c.target > 0 &&
    c.target <= 16 &&
    c.streaming >= 0 &&
    c.streaming <= c.sending &&
    c.sending <= c.occupied &&
    c.occupied <= 16 &&
    decimal(c.queued) &&
    decimal(c.observed_ms) &&
    BigInt(c.observed_ms) <= 8640000000000000n &&
    !!c.epoch_id
  )
}

interface Frame {
  event: string
  id: string
  data: string
}

// Neither TCP chunks nor UTF-8 code points are guaranteed to end on a line boundary.
export async function* frames(body: ReadableStream<Uint8Array>, ping: () => void): AsyncGenerator<Frame> {
  const reader = body.getReader()
  const decoder = new TextDecoder()
  let buffer = '',
    event = '',
    id = ''
  let values: string[] = []
  try {
    while (true) {
      const chunk = await reader.read()
      if (chunk.done) return
      ping()
      buffer += decoder.decode(chunk.value, { stream: true })
      for (;;) {
        const i = buffer.search(/[\n\r]/)
        if (i === -1 || (buffer[i] === '\r' && i === buffer.length - 1)) break
        const line = buffer.slice(0, i)
        buffer = buffer.slice(i + (buffer.startsWith('\r\n', i) ? 2 : 1))
        if (!line) {
          if (values.length) yield { event, id, data: values.join('\n') }
          event = id = ''
          values = []
          continue
        }
        const split = line.indexOf(':')
        const field = split === -1 ? line : line.slice(0, split)
        const value = split === -1 ? '' : line.slice(split + 1).replace(/^ /, '')
        if (field === 'event') event = value
        if (field === 'id') id = value
        if (field === 'data') values.push(value)
      }
    }
  } finally {
    await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
}

export type Connection = 'loading' | 'live' | 'offline' | 'invalid' | 'sync'
interface Observer {
  snapshot: (s: Snapshot) => void
  capacity: (c: Capacity) => void
  invalidate: (change?: Change) => void
  status: (status: Connection) => void
  expired: () => void
}

export class Reset extends Error {}
export function applyFrame(
  frame: Frame,
  cursor: string,
  observer: Pick<Observer, 'invalidate' | 'capacity'>,
) {
  if (frame.event === 'reset_required') throw new Reset()
  if (frame.event === 'capacity') {
    const capacity: Capacity = JSON.parse(frame.data)
    if (!validCapacity(capacity)) throw new Reset('invalid')
    observer.capacity(capacity)
  }
  if (frame.event !== 'change') return cursor
  const change: Change = JSON.parse(frame.data)
  if (!decimal(frame.id) || frame.id !== change.event_id || !decimal(change.revision)) throw new Reset()
  if (BigInt(frame.id) <= BigInt(cursor)) return cursor
  observer.invalidate(change)
  return frame.id
}

// Own a single stream for this window. A retry resumes the durable cursor. A reset
// invalidates the entire read model and obtains a fresh cursor before subscribing.
export async function follow(client: Client, observer: Observer, signal: AbortSignal) {
  let cursor: string | undefined
  let epoch: string | undefined
  let failures = 0
  let resumed = false
  while (!signal.aborted) {
    const stream = new AbortController()
    let timer: ReturnType<typeof setTimeout>
    function heartbeat() {
      clearTimeout(timer)
      timer = setTimeout(() => stream.abort(), 35000)
    }
    function validateEpoch(c: Capacity) {
      if (epoch && c.epoch_id !== epoch) {
        observer.expired()
        throw new Reset()
      }
      epoch = c.epoch_id
    }
    try {
      if (cursor === undefined) {
        const snap = await client.get<Snapshot>('snapshot', signal)
        if (!validCapacity(snap.capacity) || !decimal(snap.cursor)) throw new Reset('invalid')
        validateEpoch(snap.capacity)
        observer.snapshot(snap)
        cursor = snap.cursor
        resumed = false
      }
      heartbeat()
      const response = await client.events(cursor, AbortSignal.any([stream.signal, signal]), resumed)
      if (!response.body || !response.headers.get('content-type')?.startsWith('text/event-stream'))
        throw new Reset()
      if (resumed) observer.invalidate()
      resumed = true
      observer.status('live')
      for await (const frame of frames(response.body, heartbeat)) {
        failures = 0
        cursor = applyFrame(frame, cursor, {
          invalidate: observer.invalidate,
          capacity: (c) => {
            validateEpoch(c)
            observer.capacity(c)
          },
        })
      }
      throw new Error('Stream closed')
    } catch (error) {
      if (signal.aborted) return
      if (error instanceof Reset || error instanceof SyntaxError) {
        cursor = undefined
        observer.status(error.message === 'invalid' ? 'invalid' : 'sync')
      } else observer.status('offline')
    } finally {
      clearTimeout(timer!)
      stream.abort()
    }
    const wait = Math.min(15000, 400 * 2 ** failures++) * (1 + Math.random() / 3)
    await new Promise<void>((resolve) => {
      function done() {
        clearTimeout(id)
        signal.removeEventListener('abort', done)
        resolve()
      }
      const id = setTimeout(done, wait)
      signal.addEventListener('abort', done, { once: true })
    })
  }
}
