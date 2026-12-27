import type { ClientSession, Command, CreateRun, Problem, Receipt } from './generated'

export class Failure extends Error {
  problem: Problem
  retryMs: number
  constructor(problem: Problem, retryAfter?: string | null) {
    super(problem.detail)
    this.problem = problem
    this.retryMs =
      retryAfter && /^\d+$/.test(retryAfter)
        ? Number(retryAfter) * 1000
        : Math.max(0, (Date.parse(retryAfter ?? '') || 0) - Date.now())
  }
}

export function describe(error: unknown) {
  if (error instanceof Failure) {
    const { code, detail, request_id } = error.problem
    const explanation: Record<string, string> = {
      stale_revision: '실행이 변경됐습니다. 최신 내용을 확인하고 다시 결정해 주세요.',
      attempt_changed: '현재 작업 시도가 변경됐습니다. 최신 시도를 확인해 주세요.',
      candidate_changed: '검증 대상이 달라졌습니다. 새 근거를 확인해 주세요.',
      check_changed: '검사 회차가 변경됐습니다. 새 근거를 확인해 주세요.',
      command_conflict: '이미 사용된 요청 ID입니다.',
      outcome_unknown: '이전 작업의 실행 여부와 미확정 비용을 먼저 확인해 주세요.',
      base_changed: '기준 커밋이 변경됐습니다. 새 SHA를 확인한 뒤 다시 요청해 주세요.',
      log_expired: '이 구간의 로그는 만료됐습니다.',
    }
    return (explanation[code] ?? detail) + ' · 요청 ' + request_id
  }
  return '데몬 응답을 받지 못했습니다. 연결을 확인해 주세요.'
}

export type Mutation = { run?: undefined; body: CreateRun } | { run: string; body: Command }

export class Client {
  private session?: ClientSession
  private expired: () => void
  private lifetime = new AbortController()
  constructor(expired: () => void) {
    this.expired = expired
  }

  get permissions() {
    return this.session?.permissions ?? []
  }
  get signal() {
    return this.lifetime.signal
  }
  close() {
    this.session = undefined
    this.lifetime.abort()
  }
  async connect(code: string) {
    this.session = await (await this.request('auth/exchange', undefined, { code })).json()
    return this.session!
  }
  async logout() {
    await this.request('auth/logout', undefined, null)
  }

  async get<T>(path: string, signal?: AbortSignal): Promise<T> {
    return (await this.request(path, signal)).json()
  }
  async send({ run, body }: Mutation): Promise<Receipt> {
    return (await this.request(run ? 'runs/' + run + '/commands' : 'runs', undefined, body)).json()
  }
  events(after: string, signal: AbortSignal, resumed: boolean) {
    return this.request('events?after=' + after, signal, undefined, resumed ? after : '')
  }

  private async request(path: string, signal?: AbortSignal, body?: object | null, lastId?: string) {
    const post = body !== undefined
    const stream = lastId !== undefined
    const headers = new Headers({ Accept: stream ? 'text/event-stream' : 'application/json' })
    if (body) headers.set('Content-Type', 'application/json')
    if (lastId) headers.set('Last-Event-ID', lastId)
    if (this.session) {
      headers.set('X-Meteg-Session', this.session.session_token)
      if (post) headers.set('X-CSRF-Token', this.session.csrf_token)
    }
    const signals = [this.signal]
    if (signal) signals.push(signal)
    if (!stream) signals.push(AbortSignal.timeout(15000))
    const response = await fetch('/api/v1/' + path, {
      method: post ? 'POST' : 'GET',
      headers,
      body: body ? JSON.stringify(body) : undefined,
      mode: 'same-origin',
      credentials: 'omit',
      cache: 'no-store',
      redirect: 'error',
      signal: AbortSignal.any(signals),
    })
    if (!response.ok) {
      if (this.session && (response.status === 401 || (stream && response.status === 403))) {
        this.expired()
      }
      throw new Failure(await response.json(), response.headers.get('Retry-After'))
    }
    return response
  }
}

export async function pages<T>(client: Client, url: string, signal: AbortSignal, limit = Infinity) {
  const items: T[] = []
  let cursor: string | null = null
  let count = 0
  do {
    const suffix: string = cursor
      ? (url.includes('?') ? '&' : '?') + 'cursor=' + encodeURIComponent(cursor)
      : ''
    const page: { items: T[]; next_cursor: string | null } = await client.get(url + suffix, signal)
    items.push(...page.items)
    cursor = page.next_cursor
    count++
  } while (cursor && count < limit)
  return { items, more: !!cursor }
}
