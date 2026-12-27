import assert from 'node:assert/strict'
import { after, before, test } from 'node:test'
import { chromium } from 'playwright-core'

const bundle = new URL('../dist/index.html', import.meta.url)
let browser
before(async () => {
  const executablePath = process.env.CHROME_PATH
  browser = await chromium.launch(executablePath ? { executablePath } : { channel: 'chrome' })
})
after(async () => browser?.close())

async function open(t, mobile = false) {
  const page = await browser.newPage({
    offline: true,
    isMobile: mobile,
    hasTouch: mobile,
    viewport: mobile ? { width: 390, height: 844 } : { width: 1440, height: 900 },
  })
  page.setDefaultTimeout(5_000)
  const errors = []
  page.on('pageerror', (error) => errors.push(error.message))
  page.on('request', (request) => {
    if (/^https?:/.test(request.url())) errors.push(request.url())
  })
  t.after(async () => {
    await page.close()
    assert.deepEqual(errors, [])
  })
  await page.goto(bundle.href)
  const scenario = page.getByRole('combobox', { name: '시뮬레이션 상황' })
  const gauge = page.getByRole('img', { name: /모델 전송/ })
  const table = page.getByRole('table')
  const detail = page.getByRole('complementary', { name: '호출 상세' })
  return { page, scenario, gauge, table, detail }
}

test('offline launch opens B and clicking another row changes the call details', async (t) => {
  const { scenario, table, detail } = await open(t)
  assert.equal(await scenario.inputValue(), 'B')
  await detail.getByText('call-28', { exact: true }).waitFor()
  await detail.getByText('+50 ms', { exact: true }).waitFor()
  await detail.getByText('+200 ms', { exact: true }).waitFor()
  await table.getByRole('cell', { name: '헤더 대기' }).click()
  await detail.getByRole('heading', { name: '금액 파서 수정' }).waitFor()
  await detail.getByText('call-29', { exact: true }).waitFor()
})

test('A–F render the initial capacity breakdown with the fixed limit of 16', async (t) => {
  const { scenario, gauge } = await open(t)
  // Sent, limit, target, queued, open, other sent, held, free.
  const counts = {
    A: [0, 16, 16, 0, 0, 0, 0, 16],
    B: [15, 16, 16, 1, 13, 2, 1, 0],
    C: [16, 16, 16, 1, 16, 0, 0, 0],
    D: [10, 16, 16, 3, 8, 2, 2, 4],
    E: [12, 16, 8, 2, 9, 3, 0, 4],
    F: [8, 16, 8, 1, 6, 2, 0, 8],
  }
  for (const [id, expected] of Object.entries(counts)) {
    await scenario.selectOption(id)
    const label = await gauge.getAttribute('aria-label')
    assert.deepEqual(label.match(/\d+/g).map(Number), expected, id)
  }
})

test('D exposes the rate limit and links the retry to the previous HTTP 429', async (t) => {
  const { page, scenario, table, detail } = await open(t)
  await scenario.selectOption('D')
  await page.getByRole('button', { name: '대기 호출 찾기' }).click()
  await table.getByText('제공자 한도').waitFor()
  await detail.getByText(/HTTP 429/).waitFor()
  await detail.getByText(/12:00:50 KST/).waitFor()
  await page.getByRole('button', { name: '다른 실행도 확인' }).click()
  await table.getByText('예산 부족').waitFor()
  await table.getByText('사유 미확인').waitFor()
  await detail.getByRole('button', { name: /이전 호출/ }).click()
  await detail.getByText('call-44', { exact: true }).waitFor()
  await detail.getByText(/HTTP 429/).waitFor()
})

test('pause, resume, same-scenario restart and reset use the right replay time', async (t) => {
  const { page, gauge } = await open(t)
  const initial = await gauge.getAttribute('aria-label')
  await page.clock.install({ time: new Date('2026-12-27T03:00:00Z') })
  await page.clock.pauseAt(new Date('2026-12-27T03:00:10Z'))
  await page.getByRole('button', { name: '재생', exact: true }).click()
  await page.getByRole('button', { name: '일시정지' }).waitFor()
  await page.clock.runFor(4_100)
  await page.getByText('12:00:34 KST').waitFor()
  await page.getByRole('button', { name: '일시정지' }).click()
  await page.clock.runFor(6_000)
  await page.getByText('12:00:34 KST').waitFor()
  assert.notEqual(await gauge.getAttribute('aria-label'), initial)
  await page.getByRole('button', { name: '재생', exact: true }).click()
  await page.clock.runFor(4_300)
  await page.getByText('12:00:38 KST').waitFor()
  await page.getByRole('button', { name: '새 실행' }).click()
  await page.getByRole('dialog').getByRole('button', { name: '시뮬레이션 시작' }).click()
  await page.clock.runFor(1_500)
  await page.getByText('12:00:31 KST').waitFor()
  await page.getByRole('button', { name: '처음으로' }).click()
  await page.getByText('12:00:30 KST').waitFor()
  assert.equal(await gauge.getAttribute('aria-label'), initial)
})

test('a narrow touch screen opens call details and returns via close or Back', async (t) => {
  const { page, table, detail } = await open(t, true)
  const task = table.getByRole('button', { name: 'CSV 출력 포맷 수정' })
  await task.waitFor()
  assert.equal(await detail.isVisible(), false)
  await task.tap()
  await detail.getByText('call-28', { exact: true }).waitFor()
  await detail.getByRole('button', { name: '상세 닫기' }).tap()
  await detail.waitFor({ state: 'hidden' })
  await table.getByRole('button', { name: '금액 파서 수정' }).tap()
  await detail.getByText('call-29', { exact: true }).waitFor()
  await page.goBack()
  await detail.waitFor({ state: 'hidden' })
  await task.waitFor()
})

test('diagnosis actions follow the target and distinguish selected-run versus global waiting', async (t) => {
  const { page, scenario, table, detail } = await open(t)
  await scenario.selectOption('A')
  await page.getByRole('button', { name: '작업 보기', exact: true }).click()
  await page.getByRole('heading', { name: '작업별 최근 호출' }).waitFor()
  await scenario.selectOption('E')
  await page.getByRole('button', { name: '점유 내역 보기' }).click()
  await table.getByText('CSV 출력 포맷 수정').waitFor()
  await scenario.selectOption('D')
  await page.getByRole('button', { name: '대기 호출 찾기' }).click()
  await page.getByRole('button', { name: '다른 실행도 확인' }).click()
  await page.getByRole('button', { name: '전체 대기 3' }).waitFor()
  await table.getByRole('button', { name: /지연 구간 추적/ }).click()
  await detail.getByText(/가용액/).waitFor()
  await page.goBack()
  await detail.getByText('call-45').waitFor()
  await page.getByRole('button', { name: '전체 대기 3' }).waitFor()
  await page.getByRole('button', { name: '현재 실행만' }).click()
  assert.equal(await table.getByRole('row').count(), 2)
})
test('the replay slider pauses and permits inspection at the end and the start', async (t) => {
  const { page, gauge } = await open(t)
  const initial = await gauge.getAttribute('aria-label')
  await page.getByRole('button', { name: '재생', exact: true }).click()
  const slider = page.getByRole('slider', { name: '시뮬레이션 재생 위치' })
  await slider.press('End')
  await page.getByText('12:01:00 KST').waitFor()
  await page.getByRole('button', { name: '다시 재생' }).waitFor()
  await slider.press('Home')
  await page.getByText('12:00:30 KST').waitFor()
  assert.equal(await gauge.getAttribute('aria-label'), initial)
})
