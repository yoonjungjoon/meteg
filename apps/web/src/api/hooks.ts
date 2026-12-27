import { useCallback, useEffect, useRef, useState } from 'react'
import { describe, Failure, type Client, type Mutation } from './client'
import { follow, validCapacity, type Connection } from './events'
import type { Capacity, Change, Receipt, Snapshot } from './generated'

type Load<T> = (signal: AbortSignal) => Promise<T>

// 'key' identifies the selected resource. 'version' requests a fresh read while
// keeping the previous content and scroll position visible but read-only.
export function useRead<T>(key: string | undefined, version: number, load: Load<T>) {
  const [state, set] = useState<{ key: string; value?: T; version: number; error?: string }>()
  const [retry, bump] = useState(0)
  const loader = useRef(load)
  loader.current = load
  useEffect(() => {
    if (!key) return
    const c = new AbortController()
    loader
      .current(c.signal)
      .then((value) => {
        if (!c.signal.aborted) set({ key, value, version })
      })
      .catch((error) => {
        if (!c.signal.aborted)
          set((old) => ({
            key,
            version,
            value:
              old?.key === key && !(error instanceof Failure && [403, 404].includes(error.problem.status))
                ? old.value
                : undefined,
            error: describe(error),
          }))
      })
    return () => c.abort()
  }, [key, version, retry])
  const result = key && state?.key === key ? state : undefined
  return {
    data: result?.value,
    error: result?.error,
    fresh: result?.version === version && !result.error,
    retry: () => bump((n) => n + 1),
  }
}

type Revisions = { serial: number; global: number; byId: Map<string, number> }
export function useFeed(client: Client, expired: () => void) {
  const [snapshot, setSnapshot] = useState<Snapshot>()
  const [connection, status] = useState<Connection>('loading')
  const [revisions, update] = useState<Revisions>({ serial: 0, global: 0, byId: new Map() })
  const [dirty, mark] = useState(new Set<string>())
  const [generation, restart] = useState(0)
  const buffer = useRef(new Set<string>())
  const register = useCallback((change?: Change) => {
    if (change?.kind === 'log.appended' && change.refs.attempt_id) {
      buffer.current.add('log:' + change.refs.attempt_id)
    } else {
      const key = change?.run_id ?? '*'
      if (!buffer.current.has(key)) mark((set) => new Set(set).add(key))
      buffer.current.add(key)
    }
  }, [])

  useEffect(() => {
    const stop = new AbortController()
    let latest = -1n
    let pending: AbortController | undefined
    let epoch: string
    function accept(c: Capacity) {
      if (latest > BigInt(c.observed_ms)) return
      latest = BigInt(c.observed_ms)
      setSnapshot((old) => old && { ...old, capacity: c })
    }
    function install(s: Snapshot) {
      epoch = s.capacity.epoch_id
      const newer = BigInt(s.capacity.observed_ms) >= latest
      if (newer) latest = BigInt(s.capacity.observed_ms)
      setSnapshot((old) => (old && !newer ? { ...s, capacity: old.capacity } : s))
    }
    function reset() {
      status('sync')
      restart((n) => n + 1)
    }
    void follow(
      client,
      {
        snapshot: (s) => {
          pending?.abort()
          install(s)
          register()
        },
        capacity: accept,
        invalidate: register,
        status,
        expired,
      },
      stop.signal,
    )

    // Keep one snapshot refresh in flight, coalescing bursts of call changes.
    const poll = setInterval(async () => {
      if (!buffer.current.size || pending) return
      const changes = buffer.current
      buffer.current = new Set()
      const refresh = [...changes].some((k) => !k.startsWith('log:'))
      if (refresh) {
        const c = (pending = new AbortController())
        try {
          const s = await client.get<Snapshot>('snapshot', c.signal)
          if (c.signal.aborted) return
          if (epoch !== s.capacity.epoch_id) return expired()
          if (!validCapacity(s.capacity)) return reset()
          install(s)
        } catch {
          if (!c.signal.aborted) reset()
          return
        } finally {
          pending = undefined
        }
      }
      const waiting = new Set(buffer.current)
      mark(waiting)
      update((prev) => {
        const serial = prev.serial + 1
        if (changes.has('*')) return { serial, global: serial, byId: new Map() }
        const byId = new Map(prev.byId)
        for (const key of changes) byId.set(key, serial)
        return { ...prev, serial, byId }
      })
    }, 120)
    return () => {
      clearInterval(poll)
      stop.abort()
      pending?.abort()
    }
  }, [client, expired, generation, register])
  return {
    snapshot,
    connection,
    refresh: () => register(),
    version: (id: string) => revisions.byId.get(id) ?? revisions.global,
    canAct: (id: string) =>
      connection === 'live' && !snapshot?.capacity.recovering && !dirty.has('*') && !dirty.has(id),
  }
}

const effects: Record<Receipt['effect'], string> = {
  created: '새 실행이 접수됐습니다.',
  cancellation_requested: '중지 요청됨 · 남은 호출과 비용을 정리 중입니다.',
  retry_queued: '재배정 대기',
  input_recorded: '답변 기록됨',
  approval_recorded: '승인 기록됨 · 다른 검사 진행 중',
  accepted: '로컬 후보 수락됨',
  rejected: '반려됨 · 재작업 선택 필요',
}
export function useCommands(client: Client, refresh: () => void, created: (id: string) => void) {
  const [notice, show] = useState('')
  const [lost, save] = useState<Mutation>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<Failure>()
  const lock = useRef(false)
  async function submit(action: Mutation) {
    if (lock.current || (lost && lost !== action)) return
    lock.current = true
    setBusy(true)
    setError(undefined)
    try {
      const receipt = await client.send(action)
      save(undefined)
      show(effects[receipt.effect])
      refresh()
      if (receipt.effect === 'created') created(receipt.run_id)
      return receipt
    } catch (e) {
      if (e instanceof Failure) {
        setError(e)
        show(describe(e))
        if (e.problem.status === 409) refresh()
        if (e.problem.retryable || e.problem.status === 500) {
          save(action)
          if (e.retryMs) await new Promise((resolve) => setTimeout(resolve, e.retryMs))
        } else save(undefined)
      } else {
        save(action)
        show('응답을 받지 못했습니다. 같은 명령 ID로 처리 여부를 확인하세요.')
      }
    } finally {
      lock.current = false
      setBusy(false)
    }
  }
  return {
    notice,
    error,
    busy,
    locked: busy || !!lost,
    submit,
    dismiss: () => show(''),
    retry: lost ? () => submit(lost) : undefined,
  }
}

export type Commands = ReturnType<typeof useCommands>
