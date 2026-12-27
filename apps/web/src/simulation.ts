export type Scenario = 'A' | 'B' | 'C' | 'D' | 'E' | 'F'
export type Phase = 'stream' | 'token' | 'headers' | 'reserved' | 'queued' | 'done' | 'failed'

export type Call = {
  id: string
  runId: string
  task: string
  model: string
  provider: string
  slot: number | null
  phase: Phase
  turn: string
  attempt: number
  tryNo: number
  queuedAt: number
  sentAt: number | null
  headersAt: number | null
  firstAt: number | null
  endAt: number | null
  reason?: 'rate_limited' | 'budget_exhausted' | 'capacity'
  notBefore?: number
  httpStatus?: number
}

export type Run = {
  id: string
  project: string
  goal: string
  budget: number
  spent: number
  held: number
}

export const runs: Run[] = [
  { id: 'run-42', project: 'ledger', goal: '금액 내보내기 오류 수정', budget: 2.5, spent: 0.8, held: 0.2 },
  { id: 'run-41', project: 'ledger', goal: '정산 테스트 보강', budget: 1.5, spent: 0.35, held: 0.12 },
  { id: 'run-40', project: 'catalog', goal: '상품 색인 점검', budget: 3.0, spent: 1.2, held: 0.18 },
  { id: 'run-39', project: 'catalog', goal: '검색 필터 개선', budget: 2.0, spent: 0.74, held: 0.08 },
  { id: 'run-38', project: 'gateway', goal: '요청 지연 원인 조사', budget: 1.0, spent: 0.75, held: 0.25 },
]

// Milliseconds from 12:00:00 KST. Each replay starts at 12:00:30.
const START = 30_000
export const DURATION = 30_000

const providers = {
  'GPT-5.2': 'OpenAI',
  'GPT-5 mini': 'OpenAI',
  'Sonnet 4.5': 'Anthropic',
  'Opus 4.5': 'Anthropic',
  'Gemini 3 Pro': 'Google',
}

type Request = Pick<Call, 'id' | 'runId' | 'task' | 'provider' | 'model' | 'turn' | 'attempt' | 'tryNo'>
type Plan = Omit<Call, 'phase'> & { reservedAt: number | null }

function request(id: number, run: number, task: string, model: keyof typeof providers): Request {
  return {
    id: `call-${id}`,
    runId: `run-${run}`,
    task,
    provider: providers[model],
    model,
    turn: `turn-${id}`,
    attempt: 1,
    tryNo: 1,
  }
}

function exchange(
  job: Request,
  slot: number,
  sentAt: number,
  endAt: number,
  headerDelay: number,
  tokenDelay: number | null,
  httpStatus = 200,
): Plan {
  return {
    ...job,
    slot,
    queuedAt: Math.max(0, sentAt - 1_005),
    reservedAt: sentAt - 120,
    sentAt,
    headersAt: sentAt + headerDelay,
    firstAt: tokenDelay === null ? null : sentAt + tokenDelay,
    endAt,
    httpStatus,
  }
}

const csv = { ...request(28, 42, 'CSV 출력 포맷 수정', 'GPT-5.2'), turn: 'turn-14', attempt: 2, tryNo: 2 }
const rounding = request(45, 42, '반올림 규칙 검토', 'Gemini 3 Pro')
const index = request(46, 40, '색인 누락 조사', 'Sonnet 4.5')
const history = [
  exchange(request(26, 42, '통화 코드 확인', 'GPT-5 mini'), 16, 11_750, 19_020, 112, 327),
  exchange(request(25, 42, '오류 사례 수집', 'Sonnet 4.5'), 15, 3_810, 12_320, 95, 466),
  exchange({ ...csv, id: 'call-27', tryNo: 1 }, 5, 320, 792, 420, null, 429),
]

// The same work can be observed at different stages in each independent fixture.
function initial(scenario: Scenario, count: number): Plan[] {
  const delayed = scenario !== 'C'
  const preparing = scenario === 'B' || scenario === 'D'
  const calls = [
    exchange(csv, 5, 2_005, 58_500, 50, 200),
    exchange(
      request(29, 42, '금액 파서 수정', 'Sonnet 4.5'),
      8,
      28_900,
      61_300,
      delayed ? 4_100 : 84,
      delayed ? 5_720 : 320,
    ),
    exchange(
      request(30, 42, '소수점 정밀도 검토', 'Gemini 3 Pro'),
      2,
      27_500,
      57_300,
      250,
      delayed ? 6_950 : 560,
    ),
    exchange(
      request(31, 42, '영수증 대조', 'GPT-5 mini'),
      3,
      5_370,
      scenario === 'C' ? 33_000 : 38_600,
      114,
      375,
    ),
    exchange(request(32, 42, '빈 값 처리 검증', 'GPT-5.2'), 4, 16_570, 42_100, 110, 765),
    exchange(request(33, 41, '정산 합계 검증', 'Sonnet 4.5'), 6, 12_530, 40_400, 110, 780),
    exchange(request(34, 40, '중복 상품 조사', 'GPT-5 mini'), 7, 8_420, 47_000, 230, 1_256),
    exchange(
      request(35, 39, '필터 조건 분석', 'Gemini 3 Pro'),
      1,
      28_150,
      51_600,
      delayed ? 7_220 : 145,
      delayed ? 8_550 : 750,
    ),
    exchange(request(36, 42, '음수 금액 점검', 'Sonnet 4.5'), 12, 29_050, 61_200, 145, 720),
    exchange(
      request(37, 41, '환율 경계값 검증', 'Opus 4.5'),
      9,
      28_570,
      56_800,
      scenario === 'E' ? 8_350 : 200,
      scenario === 'E' ? 9_260 : 454,
    ),
    exchange(request(38, 40, '색인 성능 분석', 'GPT-5.2'), 10, 11_800, 45_800, 300, 3_150),
    exchange(request(39, 42, '합계 행 비교', 'Gemini 3 Pro'), 11, 23_320, 59_000, 165, 451),
    exchange(request(40, 42, '구분자 동작 확인', 'GPT-5 mini'), 13, 18_950, 63_600, 260, 2_235),
    exchange(request(41, 42, '날짜 형식 검토', 'Opus 4.5'), 14, 20_550, 54_000, 155, 710),
    exchange(request(42, 42, '통합 테스트 검토', 'GPT-5.2'), 15, 21_970, 53_200, 232, 472),
    exchange(request(43, 38, '요청 기록 분석', 'Sonnet 4.5'), 16, 21_940, 48_400, 110, 889),
  ]
  return calls.slice(0, count).map((call) => {
    if ((preparing && call.slot === 12) || (scenario === 'D' && call.slot === 9)) {
      const sentAt = call.slot === 12 ? 35_200 : 37_500
      return { ...call, reservedAt: 29_300, sentAt, headersAt: sentAt + 850, firstAt: sentAt + 2_140 }
    }
    return call
  })
}

function arrivals(scenario: Scenario): Plan[] {
  if (scenario === 'A') {
    return [
      exchange(rounding, 1, 34_005, 46_820, 630, 1_900),
      exchange(index, 2, 38_750, 52_140, 155, 710),
      exchange(request(47, 42, '출력 결과 대조', 'GPT-5.2'), 3, 43_840, 59_300, 340, 1_225),
      exchange(request(48, 41, '수수료 검증', 'GPT-5 mini'), 1, 49_620, 62_400, 160, 640),
    ]
  }
  if (scenario === 'D') {
    return [
      {
        ...exchange({ ...rounding, tryNo: 2 }, 3, 51_800, 59_600, 340, 1_070),
        queuedAt: 20_000,
        reservedAt: 51_000,
        reason: 'rate_limited',
        notBefore: 50_000,
      },
      {
        ...request(47, 38, '지연 구간 추적', 'GPT-5.2'),
        queuedAt: 22_600,
        reason: 'budget_exhausted',
        reservedAt: null,
        slot: null,
        sentAt: null,
        headersAt: null,
        firstAt: null,
        endAt: null,
      },
      { ...exchange(index, 13, 41_020, 56_310, 152, 740), queuedAt: 25_320, reservedAt: 40_200 },
      exchange({ ...rounding, id: 'call-44' }, 13, 19_230, 19_920, 613, null, 429),
    ]
  }
  // E must drain below 8 before admitting either request. In B/C/F the
  // first queued request follows the release of slot 3.
  const reserve = scenario === 'E' ? 47_500 : scenario === 'C' ? 33_600 : 39_200
  const waiting: Plan[] = [
    {
      ...exchange(rounding, scenario === 'E' ? 7 : 3, reserve + 750, reserve + 11_500, 420, 1_560),
      queuedAt: 29_300,
      reservedAt: reserve,
      reason: 'capacity',
    },
  ]
  if (scenario === 'E') {
    waiting.push({
      ...exchange(index, 1, 52_970, 63_580, 410, 950),
      queuedAt: 29_600,
      reservedAt: 52_200,
      reason: 'capacity',
    })
  }
  return waiting
}

function timeline(scenario: Scenario, occupied: number, target = 16) {
  return { target, plans: [...initial(scenario, occupied), ...arrivals(scenario), ...history] }
}

const timelines = {
  A: timeline('A', 0),
  B: timeline('B', 16),
  C: timeline('C', 16),
  D: timeline('D', 12),
  E: timeline('E', 12, 8),
  F: timeline('F', 8, 8),
}

function observe(plan: Plan, now: number): Call {
  const { reservedAt, reason, notBefore, httpStatus, ...request } = plan
  const call: Call = {
    ...request,
    phase: 'queued',
    slot: null,
    sentAt: null,
    headersAt: null,
    firstAt: null,
    endAt: null,
  }
  if (reservedAt === null || now < reservedAt) return { ...call, reason, notBefore }
  call.slot = plan.slot
  call.phase = 'reserved'
  if (plan.sentAt === null || now < plan.sentAt) return call
  call.sentAt = plan.sentAt
  call.phase = 'headers'
  if (plan.headersAt !== null && now >= plan.headersAt) {
    call.headersAt = plan.headersAt
    call.httpStatus = httpStatus
    call.phase = 'token'
  }
  if (plan.firstAt !== null && now >= plan.firstAt) {
    call.firstAt = plan.firstAt
    call.phase = 'stream'
  }
  if (plan.endAt !== null && now >= plan.endAt) {
    call.endAt = plan.endAt
    call.slot = null
    call.phase = httpStatus === 200 ? 'done' : 'failed'
  }
  return call
}

export function sample(scenario: Scenario, elapsed: number) {
  const now = START + Math.max(0, Math.min(DURATION, elapsed))
  const { target, plans } = timelines[scenario]
  const calls = plans.filter((call) => call.queuedAt <= now).map((call) => observe(call, now))
  const occupied = calls.filter((call) => call.slot !== null)
  return {
    calls,
    target,
    now,
    occupied: occupied.length,
    sending: occupied.filter((call) => call.sentAt !== null).length,
    streaming: occupied.filter((call) => call.headersAt !== null).length,
    queued: calls.filter((call) => call.phase === 'queued').length,
  }
}
