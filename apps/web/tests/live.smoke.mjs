import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { after, before, test } from 'node:test'
import { chromium } from 'playwright-core'

const html = await readFile(new URL('../dist/index.html', import.meta.url))
const sha = 'a'.repeat(40)
const digest = 'sha256:' + 'b'.repeat(64)
const project = { project_id: 'p', name: 'ledger' }
const run = {
  run_id: 'r',
  project_id: 'p',
  goal: '병렬 작업 검증',
  state: 'verifying',
  revision: '7',
  base_sha: sha,
  base_ref: 'main',
  policy_id: 'check',
  current_candidate_id: 'candidate',
  updated_ms: '1',
  costs: {
    budget_micro_usd: '2500000',
    spent_micro_usd: '800000',
    held_micro_usd: '200000',
    uncertain_micro_usd: '50000',
  },
}
const capacity = {
  epoch_id: 'epoch',
  observed_ms: '1798340400123',
  occupied: 16,
  sending: 16,
  streaming: 16,
  target: 16,
  hard_limit: 16,
  queued: '1',
  writers: '0',
  checks_running: '0',
  recovering: false,
}
const task = {
  task_id: 't',
  goal: '병렬 작업 검증 (1)',
  role: 'researcher',
  state: 'running',
  parent_ids: [],
  current_attempt_id: 'a',
  generation: '1',
  allowed_actions: ['cancel'],
}
const sending = {
  call_id: 'c1',
  attempt_id: 'a',
  model: 'stream',
  provider: 'mock',
  slot: 1,
  run_id: 'r',
  task_id: 't',
  session_id: 'sess',
  turn_id: 't1',
  try_no: '1',
  state: 'in_flight',
  sent_ns: '9007199254740993',
  headers_ns: '9007199304740993',
  first_token_ns: '9007199454740993',
  ended_ns: null,
  http_status: 200,
  queued_ms: '1798340400000',
  not_before_ms: '1798340400000',
  intent_ms: '1798340400100',
}
const waiting = {
  ...sending,
  call_id: 'c2',
  turn_id: 't2',
  state: 'queued',
  try_no: '2',
  slot: null,
  reason: 'rate_limited',
  not_before_ms: '1798340410000',
  sent_ns: null,
  headers_ns: null,
  first_token_ns: null,
  http_status: null,
  intent_ms: null,
}
const previous = {
  ...sending,
  call_id: 'c0',
  turn_id: 't2',
  state: 'failed',
  slot: null,
  http_status: 429,
  first_token_ns: null,
}
const check = {
  check_id: 'human',
  issuer_kind: 'human',
  verdict: 'pending',
  can_review: true,
  generation: '1',
  approval_round: '1',
}
const candidate = {
  candidate_id: 'candidate',
  state: 'checking',
  run_id: 'r',
  revision: '7',
  base_sha: sha,
  policy_id: 'check',
  manifest_digest: digest,
  environment_digest: digest,
  result: { head_sha: 'c'.repeat(40) },
  approval_round: '1',
  inputs: [],
  checks: [check],
  blockers: ['human_pending', 'check_pending'],
}
const origin = 'http://127.0.0.1:'
let browser
before(async () => {
  browser = await chromium.launch(
    process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' },
  )
})
after(async () => browser?.close())
async function fixture(t) {
  const events = new Set()
  let lastId = 9007199254740992n
  const state = {
    capacity: { ...capacity },
    task: { ...task },
    candidate: structuredClone(candidate),
    commands: [],
    resumes: [],
    streams: events,
    attempts: [],
    change(kind, refs = {}) {
      const id = String(++lastId)
      for (const s of events)
        s.write(
          'event: change\nid: ' +
            id +
            '\ndata: ' +
            JSON.stringify({ event_id: id, kind, refs, run_id: 'r', revision: '7' }) +
            '\n\n',
        )
    },
  }
  const json = (res, body, status = 200) => {
    res.writeHead(status, { 'content-type': 'application/json' })
    res.end(JSON.stringify(body))
  }
  const errors = []
  const server = createServer(async (req, res) => {
    if (req.url === '/') {
      res.writeHead(200, { 'content-type': 'text/html' })
      return res.end(html)
    }
    const url = new URL(req.url, 'http://localhost')
    let content = ''
    for await (const chunk of req) content += chunk
    const path = url.pathname.slice('/api/v1/'.length)
    if (path === 'auth/exchange') {
      const { code } = JSON.parse(content)
      return json(res, {
        session_token: code + '-session',
        csrf_token: 'csrf',
        expires_ms: String(Date.now() + 60000),
        permissions: ['read', 'run', 'review'],
      })
    }
    if (!req.headers['x-meteg-session']) errors.push('missing session')
    if (req.method === 'POST' && req.headers['x-csrf-token'] !== 'csrf') errors.push('missing csrf')
    switch (path) {
      case 'snapshot':
        return json(res, {
          cursor: String(lastId),
          runs: [run],
          pending_reviews: [{ ...check, candidate_id: 'candidate', run_id: 'r' }],
          capacity: state.capacity,
        })
      case 'events': {
        state.resumes.push(req.headers['last-event-id'])
        res.writeHead(200, { 'content-type': 'text/event-stream' })
        res.write(': ready\n\n')
        events.add(res)
        res.on('close', () => events.delete(res))
        return
      }
      case 'projects':
        return json(res, { items: [project], next_cursor: null })
      case 'projects/p':
        return json(res, {
          project,
          base_ref: 'main',
          base_sha: sha,
          policies: [{ policy_id: 'check', version: '1', required_checks: [] }],
        })
      case 'runs/r':
        return json(res, {
          run,
          tasks: [state.task],
          pending_inputs: [{ input_id: 'q', task_id: 't', prompt: '이 작업을 진행할까요?' }],
          allowed_actions: ['cancel', 'provide_input', 'approve', 'reject'],
        })
      case 'runs/r/calls':
        return json(res, {
          items: [sending, previous, waiting].filter(
            (x) => !url.searchParams.has('state') || x.state === url.searchParams.get('state'),
          ),
          next_cursor: null,
        })
      case 'tasks/t/attempts':
        return json(res, {
          items: [
            { generation: '1', attempt_id: 'a', state: 'executing' },
            { generation: '2', attempt_id: 'b', state: 'executing' },
          ],
        })
      case 'attempts/a':
      case 'attempts/b':
        return json(res, { attempt: { state: 'executing' }, session_ids: [], workspaces: [], tools: [] })
      case 'attempts/a/log':
      case 'attempts/b/log': {
        const id = path.split('/')[1]
        const after = url.searchParams.get('after')
        state.attempts.push([id, after])
        if (state.longLog && id === 'a') {
          const start = Number(after)
          const end = Math.min(start + 100, state.longLog)
          const items = Array.from({ length: end - start }, (_, i) => ({
            attempt_seq: String(start + i + 1),
            created_ms: '123',
            text: '출력 ' + (start + i + 1),
          }))
          return json(res, { attempt_id: id, items, has_more: end < state.longLog, next_after: String(end) })
        }
        return json(res, {
          attempt_id: id,
          items:
            after === '0'
              ? [
                  {
                    attempt_seq: '9007199254740993',
                    created_ms: '123',
                    text: id + ' <img src=x onerror="throw Error()">',
                  },
                ]
              : [],
          has_more: false,
          next_after: '9007199254740993',
        })
      }
      case 'candidates/candidate':
        return json(res, state.candidate)
      case 'candidates/candidate/diff':
        return json(res, {
          candidate_id: 'candidate',
          manifest_digest: digest,
          patch: '+safe <script>throw Error()</script>',
          truncated: true,
        })
      case 'runs':
      case 'runs/r/commands': {
        const command = JSON.parse(content)
        state.commands.push(command)
        if (state.drop) {
          state.drop = false
          res.writeHead(202, { 'content-type': 'application/json' })
          res.end('{')
          return
        }
        if (state.conflict)
          return json(
            res,
            { code: 'stale_revision', request_id: 'conflict', status: 409, retryable: false },
            409,
          )
        return json(res, {
          effect:
            command.type === 'approve'
              ? 'approval_recorded'
              : command.type === 'cancel'
                ? 'cancellation_requested'
                : command.type === 'provide_input'
                  ? 'input_recorded'
                  : 'created',
          run_id: 'r',
          revision: '8',
        })
      }
      case 'auth/logout':
        res.writeHead(204)
        return res.end()
      default:
        errors.push(path)
        return json(res, {}, 404)
    }
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  page.setDefaultTimeout(6000)
  page.on('pageerror', (e) => errors.push(e.message))
  t.after(async () => {
    await page.close()
    server.closeAllConnections()
    server.close()
    assert.deepEqual(errors, [])
  })
  await page.goto(origin + server.address().port + '/#code=fixture')
  await page.locator('.callTable.active .tTask button').first().waitFor()
  assert.equal(new URL(page.url()).hash, '')
  assert.equal(await page.locator('.player').count(), 0)
  assert.equal(await page.evaluate(() => localStorage.length + sessionStorage.length), 0)
  const click = (name) => page.getByRole('button', { name, exact: true }).first().click()
  const tab = (name) => page.getByRole('tab', { name }).click()
  return { page, state, click, tab }
}

test('authenticated A–F, mobile layouts, previous 429, target drain, disconnect and reset', async (t) => {
  const { page, state, click } = await fixture(t)
  for (const [target, occupied, sending, streaming, queued] of [
    [16, 0, 0, 0, 0],
    [16, 16, 15, 13, 1],
    [16, 16, 16, 16, 1],
    [16, 12, 10, 8, 3],
    [8, 12, 12, 9, 2],
    [8, 8, 8, 6, 1],
  ]) {
    Object.assign(state.capacity, {
      target,
      occupied,
      sending,
      streaming,
      queued: String(queued),
      observed_ms: String(BigInt(state.capacity.observed_ms) + 1n),
    })
    for (const s of state.streams)
      s.write('event: capacity\ndata: ' + JSON.stringify(state.capacity) + '\n\n')
    const gauge = page.getByRole('img', {
      name: new RegExp(
        '모델 전송 ' + sending + '/16, 목표 ' + target + ', 대기 ' + queued + '건, 열린 응답 ' + streaming,
      ),
    })
    await gauge.waitFor()
    assert.equal(await page.locator('.gauge .free').count(), 16 - occupied)
  }
  await click('대기 호출 찾기')
  await page.locator('.tTask button').first().click()
  await page.getByText(/이전 요청이 HTTP 429/).waitFor()
  for (const width of [1440, 1024, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 900 })
    assert.ok(await page.evaluate(() => document.body.scrollWidth <= innerWidth), 'detail width ' + width)
  }
  await click('상세 닫기')
  await page.locator('.callTable').waitFor()
  for (const width of [320, 390, 768, 1024, 1440]) {
    await page.setViewportSize({ width, height: 900 })
    assert.ok(await page.evaluate(() => document.body.scrollWidth <= innerWidth), 'table width ' + width)
  }
  state.change('task.updated')
  for (const s of state.streams) s.end()
  await page.getByText(/연결 끊김/).waitFor()
  await page.getByText('연결됨', { exact: false }).waitFor()
  assert.equal(state.resumes.at(-1), '9007199254740993')
  const beforeReset = state.resumes.length
  for (const s of state.streams) s.write('event: reset_required\ndata: {"reason":"cursor_expired"}\n\n')
  await page.getByText(/변경된 상태/).waitFor()
  await page.getByText('연결됨', { exact: false }).waitFor()
  assert.equal(state.resumes.length, beforeReset + 1)
  assert.equal(state.resumes.at(-1), undefined)
  await click('로그아웃')
  await page.getByText(/이 창에서 로그아웃/).waitFor()
  assert.deepEqual(state.commands, [])
})

test('lost cancellation response uses the original id, pointer and revision', async (t) => {
  const { page, state, click } = await fixture(t)
  await page.locator('.tTask button').first().click()
  await page.getByText('+200 ms').waitFor()
  await click('이 작업 중지')
  state.drop = true
  await click('중지 요청')
  await click('같은 요청 확인')
  await page.getByText(/중지 요청됨/).waitFor()
  assert.equal(state.commands.length, 2)
  assert.deepEqual(state.commands[0], state.commands[1])
  assert.deepEqual(
    { ...state.commands[0], command_id: null },
    {
      command_id: null,
      expected_revision: '7',
      type: 'cancel',
      scope: 'task',
      task_id: 't',
      expected_attempt_id: 'a',
      expected_generation: '1',
    },
  )
})

test('a new generation isolates drafts and attempt-specific log cursors, escaping output', async (t) => {
  const { page, state, tab } = await fixture(t)
  await tab('작업')
  await page.locator('.question textarea').fill('이전 시도 답변')
  state.task.current_attempt_id = 'b'
  state.task.generation = '2'
  state.change('task.updated', { task_id: 't' })
  await page.getByText('이전 질문 초안 · 읽기 전용').waitFor()
  assert.equal(await page.locator('.question textarea').inputValue(), '')
  await tab('로그')
  await page.getByText(/b <img/).waitFor()
  assert.equal(await page.locator('.logView img').count(), 0)
  await page.getByLabel('작업 시도').selectOption('a')
  await page.getByText(/a <img/).waitFor()
  state.change('log.appended', { attempt_id: 'a', through_seq: '9007199254740994' })
  await page.waitForTimeout(450)
  assert.ok(state.attempts.some(([id, cursor]) => id === 'a' && cursor === '9007199254740993'))
  assert.deepEqual(state.commands, [])
})

test('same-SHA approval round change locks old decision and requires explicit review', async (t) => {
  const { page, state, tab, click } = await fixture(t)
  await tab('검증')
  await page.getByText('일부만 표시됨').waitFor()
  await page.getByText('필수 검사 진행 중').waitFor()
  await page.getByText('사용자 승인 대기').waitFor()
  await page.getByText(/사용자 승인 · 대기/).waitFor()
  await click('승인 검토')
  state.candidate.approval_round = '2'
  state.candidate.checks[0].approval_round = '2'
  state.change('check.updated', { candidate_id: 'candidate' })
  await page.getByText(/대상과 연결 상태/).waitFor()
  assert.equal(await page.getByRole('button', { name: '승인 기록' }).isDisabled(), true)
  await click('돌아가기')
  await click('새 근거 보기')
  await click('승인 검토')
  state.conflict = true
  await click('승인 기록')
  await page.getByText(/최신 내용을 확인/).waitFor()
  assert.equal(state.commands.length, 1)
  assert.equal(state.commands[0].approval_round, '2')
  assert.equal(state.commands[0].manifest_digest, digest)
  assert.equal(state.commands[0].head_sha, candidate.result.head_sha)
})

test('Korean composition is local and explicit creation uses a decimal micro-USD string', async (t) => {
  const { page, click, state } = await fixture(t)
  await click('새 실행')
  const goal = page.getByRole('textbox', { name: '목표' })
  await goal.fill('시뮬레이션')
  await page.getByLabel('비용 한도 (USD)').fill('1.000001')
  await goal.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
  assert.equal(state.commands.length, 0)
  await click('실행 요청')
  await page.getByText(/새 실행이 접수/).waitFor()
  assert.equal(state.commands.length, 1)
  assert.equal(state.commands[0].budget_micro_usd, '1000001')
  assert.equal(state.commands[0].base_sha, sha)
  assert.equal('deadline_ms' in state.commands[0], false)
})

test('10,000 log rows keep their position while other attempts append', async (t) => {
  const { page, tab, state } = await fixture(t)
  state.longLog = 10000
  await tab('로그')
  const box = page.locator('.logView')
  await page.locator('.logView pre').nth(9999).waitFor({ state: 'attached', timeout: 30000 })
  await box.evaluate((el) => {
    el.scrollTop = Math.round(el.scrollHeight / 2)
  })
  await page.waitForTimeout(100)
  const top = await box.evaluate((el) => el.scrollTop)
  const count = state.attempts.length
  state.change('log.appended', { attempt_id: 'b', through_seq: '13' })
  await page.waitForTimeout(300)
  assert.equal(state.attempts.length, count)
  assert.equal(await box.evaluate((el) => el.scrollTop), top)
  state.longLog++
  state.change('log.appended', { attempt_id: 'a', through_seq: '10001' })
  await page.getByText(/새 로그 1건/).waitFor()
  assert.equal(await box.evaluate((el) => el.scrollTop), top)
})
