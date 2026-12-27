import { pages, type Client } from '../../api/client'
import type { Call } from '../../api/generated'

// One worker owns each run at a time. Include the selected run in the
// concurrency limit; don't authorize or synthesize runs from global metrics.
export async function readCalls(
  client: Client,
  run: string,
  others: string[],
  count: number,
  signal: AbortSignal,
) {
  const calls = new Map<string, Call>()
  let partial = false,
    more = false,
    checked = 0
  const queue = [run, ...others]
  async function worker() {
    while (queue.length && !signal.aborted) {
      const id = queue.shift()!
      const path = 'runs/' + id + '/calls?limit=50'
      try {
        // Read separate state pages so a long history can't hide active calls.
        const filters =
          id === run ? ['', '&state=queued', '&state=reserved', '&state=in_flight'] : ['&state=queued']
        for (const filter of filters) {
          const page = await pages<Call>(client, path + filter, signal, count)
          more ||= page.more
          for (const item of page.items) calls.set(id + ':' + item.call_id, item)
        }
        checked++
      } catch (e) {
        if (id === run) throw e
        partial = true
      }
    }
  }
  await Promise.all([worker(), worker(), worker()])
  return { items: [...calls.values()], partial, more, checked }
}
