import { useEffect, useMemo, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Activity, GitBranch, ShieldCheck, SquareTerminal } from 'lucide-react'
import { DURATION, runs, sample, type Call, type Run, type Scenario } from './simulation'
import { group, type Group, type Tab } from './monitor'
import { Capacity } from './Capacity'
import { CallTable } from './Calls'
import { Detail, Logs, Review, Tasks } from './Details'
import { Header, Overlay, Projects, ProjectSwitch, reviews, type DialogName } from './Workspace'
import './styles.css'

const tabs = [
  ['calls', '호출', Activity],
  ['tasks', '작업', GitBranch],
  ['logs', '로그', SquareTerminal],
  ['review', '검증', ShieldCheck],
] as const

function useReplay() {
  const [scenario, setScenario] = useState<Scenario>('B')
  const [playing, setPlaying] = useState(false)
  const [elapsed, setElapsed] = useState(0)
  const [generation, restart] = useState(0)
  const position = useRef(0)
  useEffect(() => {
    if (!playing) return
    const base = performance.now() - position.current
    const t = window.setInterval(() => {
      position.current = Math.min(DURATION, Math.floor(performance.now() - base))
      setElapsed(position.current)
      if (position.current >= DURATION) setPlaying(false)
    }, 125)
    return () => clearInterval(t)
  }, [playing, generation])
  function reset(next: Scenario, play = false) {
    position.current = 0
    restart((n) => n + 1)
    setElapsed(0)
    setPlaying(play)
    setScenario(next)
  }
  function seek(ms: number) {
    setPlaying(false)
    position.current = ms
    setElapsed(ms)
  }
  return {
    scenario,
    elapsed,
    playing,
    reset,
    seek,
    toggle: () => setPlaying(!playing),
    pause: () => setPlaying(false),
  }
}

function useNarrow() {
  const [narrow, setNarrow] = useState(() => matchMedia('(width < 960px)').matches)
  useEffect(() => {
    const query = matchMedia('(width < 960px)')
    const update = () => setNarrow(query.matches)
    query.addEventListener('change', update)
    return () => query.removeEventListener('change', update)
  }, [])
  return narrow
}

function App() {
  const replay = useReplay()
  const { scenario, elapsed, playing } = replay
  const frame = useMemo(() => sample(scenario, elapsed), [scenario, elapsed])
  const [run, setRun] = useState(runs[0])
  const [tab, setTab] = useState<Tab>('calls')
  const [filter, setFilter] = useState<Group>('active')
  const [across, setAcross] = useState(false)
  const [id, setId] = useState<string | null>('call-28')
  const [dialog, setDialog] = useState<DialogName | null>(null)
  const [mobileDetail, setMobileDetail] = useState(false)
  const [resetKey, refreshTable] = useState(0)
  const narrow = useNarrow()
  const selected = frame.calls.find((c) => c.id === id)
  const runCalls = frame.calls.filter((c) => c.runId === run.id)
  const detailOpen = tab === 'calls' && selected && (!narrow || mobileDetail)
  const inputRef = useRef<HTMLElement | null>(null)
  const pane = useRef<HTMLDivElement>(null)
  const tablist = useRef<HTMLDivElement>(null)
  const returnView = useRef<null | {
    run: Run
    filter: Group
    across: boolean
    tab: Tab
    id: string | null
    scroll: number
  }>(null)

  function restoreView() {
    const saved = returnView.current
    if (!saved) return
    returnView.current = null
    setRun(saved.run)
    setFilter(saved.filter)
    setAcross(saved.across)
    setTab(saved.tab)
    setId(saved.id)
    requestAnimationFrame(() => {
      const table = pane.current?.querySelector('.scrollTable')
      if (table) table.scrollTop = saved.scroll
    })
  }
  useEffect(() => {
    function back() {
      setMobileDetail(false)
      restoreView()
    }
    window.addEventListener('popstate', back)
    return () => window.removeEventListener('popstate', back)
  }, [])

  useEffect(() => {
    if (!narrow || !mobileDetail || !selected) return
    const oldY = window.scrollY
    window.scrollTo(0, 0)
    return () => {
      window.requestAnimationFrame(() => {
        window.scrollTo(0, oldY)
        inputRef.current?.focus({ preventScroll: true })
      })
    }
  }, [narrow, mobileDetail, !!selected])

  function dismissMobile() {
    returnView.current = null
    if (mobileDetail && history.state?.detail) history.back()
    setMobileDetail(false)
  }
  function close() {
    if (returnView.current) {
      history.back()
      return
    }
    if (narrow) dismissMobile()
    else setId(null)
  }
  useEffect(() => {
    function esc(e: KeyboardEvent) {
      if (!dialog && e.key === 'Escape' && detailOpen) close()
    }
    document.addEventListener('keydown', esc)
    return () => document.removeEventListener('keydown', esc)
  })
  function showTab(next: Tab) {
    dismissMobile()
    setTab(next)
    if (next === 'calls' && selected) setFilter(group(selected))
  }
  function showRun(next: Run, calls = frame.calls, view: Tab = 'calls') {
    dismissMobile()
    setDialog(null)
    setRun(next)
    setTab(view)
    setFilter('active')
    setAcross(false)
    setId(calls.find((c) => c.runId === next.id && group(c) === 'active')?.id ?? null)
    refreshTable((v) => v + 1)
  }
  function choose(next: Scenario, nextRun = runs[0], play = false) {
    replay.reset(next, play)
    showRun(nextRun, sample(next, 0).calls)
  }
  function select(c: Call) {
    setDialog(null)
    const next = runs.find((item) => item.id === c.runId)!
    if (!returnView.current && ((narrow && !mobileDetail) || (across && next.id !== run.id))) {
      returnView.current = {
        run,
        filter,
        across,
        tab,
        id,
        scroll: pane.current?.querySelector('.scrollTable')?.scrollTop ?? 0,
      }
      history.pushState({ detail: true }, '')
    }
    if (next.id !== run.id) setRun(next)
    if (group(c) !== 'waiting') setAcross(false)
    setFilter(group(c))
    setTab('calls')
    setId(c.id)
    if (narrow && !mobileDetail) {
      replay.pause()
      inputRef.current = document.activeElement as HTMLElement
      setMobileDetail(true)
    }
  }
  function list(next: Group, all = false) {
    returnView.current = null
    const available = runCalls.filter((c) => group(c) === next)
    if (next === 'waiting') available.sort((a, b) => a.queuedAt - b.queuedAt)
    const focused = available[0]
    setFilter(next)
    setAcross(all)
    setId(focused?.id ?? null)
    setTab('calls')
  }
  function filterModel(model: string) {
    if (!model || selected?.model === model) return
    setId(runCalls.find((c) => c.model === model && group(c) === filter)?.id ?? null)
  }
  function inspect(kind: Group | 'tasks') {
    if (kind === 'tasks') showTab('tasks')
    else {
      const lookElsewhere = kind === 'waiting' && !runCalls.some((c) => group(c) === 'waiting')
      list(kind, lookElsewhere)
    }
    refreshTable((v) => v + 1)
    requestAnimationFrame(() => {
      if (narrow) pane.current?.scrollIntoView({ block: 'start' })
      pane.current
        ?.querySelector<HTMLButtonElement>(
          '.tTask button, .alternate .listRow, #tasks-tab[aria-selected=true]',
        )
        ?.focus({ preventScroll: true })
    })
  }

  return (
    <>
      <a className="skip" href="#calls">
        호출 목록 바로가기
      </a>
      <Header open={setDialog} home={() => showRun(run)} />
      <main className={narrow && detailOpen ? 'focusDetail' : ''}>
        <Capacity
          frame={frame}
          scenario={scenario}
          elapsed={elapsed}
          playing={playing}
          choose={choose}
          seek={replay.seek}
          play={() => (elapsed >= DURATION ? choose(scenario, run, true) : replay.toggle())}
          inspect={inspect}
        />
        <div className="workspace">
          <aside className="side" aria-label="프로젝트 및 실행">
            <Projects runs={runs} run={run} select={(r) => showRun(r)} />
          </aside>
          <section className="run" ref={pane} id="calls" aria-label="선택한 실행">
            <div className="runTitle">
              <ProjectSwitch open={() => setDialog('projects')} run={run} />
              <h2>{run.goal}</h2>
              <code>{run.id}</code>
            </div>
            <div
              className="tabs"
              role="tablist"
              aria-label="실행 상세"
              ref={tablist}
              onKeyDown={(e) => {
                if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return
                e.preventDefault()
                const buttons = [...tablist.current!.querySelectorAll('button')]
                const index = buttons.indexOf(e.target as HTMLButtonElement)
                const n =
                  e.key === 'Home'
                    ? 0
                    : e.key === 'End'
                      ? buttons.length - 1
                      : (index + (e.key === 'ArrowRight' ? 1 : -1) + buttons.length) % buttons.length
                buttons[n].focus()
              }}
            >
              {tabs.map(([key, name, Icon]) => (
                <button
                  key={key}
                  id={key + '-tab'}
                  role="tab"
                  aria-selected={tab === key}
                  tabIndex={tab === key ? 0 : -1}
                  aria-controls="panel"
                  onClick={() => showTab(key)}
                >
                  <Icon size={16} />
                  {name}
                </button>
              ))}
            </div>
            <div role="tabpanel" id="panel" aria-labelledby={tab + '-tab'}>
              {tab === 'calls' && (
                <CallTable
                  key={run.id + resetKey}
                  calls={frame.calls}
                  runs={runs}
                  run={run}
                  now={frame.now}
                  filter={filter}
                  across={across}
                  selected={id}
                  select={select}
                  change={list}
                  expand={() => list('waiting', !across)}
                  filterModel={filterModel}
                />
              )}
              {tab === 'tasks' && <Tasks calls={runCalls} select={select} />}
              {tab === 'logs' && (
                <Logs calls={runCalls} selected={selected} select={(c) => setId(c?.id ?? null)} />
              )}
              {tab === 'review' && (
                <Review
                  run={run}
                  checks={reviews.filter((r) => r.runId === run.id).map((r) => r.name)}
                  open={() => setDialog('reviews')}
                />
              )}
            </div>
          </section>
          {detailOpen && (
            <Detail
              key={selected.id}
              run={run}
              c={selected}
              calls={frame.calls}
              now={frame.now}
              mobile={narrow}
              select={select}
              close={close}
              show={showTab}
            />
          )}
        </div>
      </main>
      {dialog && (
        <Overlay
          name={dialog}
          close={() => setDialog(null)}
          runs={runs}
          run={run}
          calls={frame.calls}
          scenario={scenario}
          select={(r) => showRun(r)}
          openCall={select}
          review={(r) => showRun(r, frame.calls, 'review')}
          start={(s, r) => choose(s, r, true)}
        />
      )}
    </>
  )
}
createRoot(document.getElementById('root')!).render(<App />)
