import { label } from './features/labels'
import { useEffect, useRef, useState } from 'react'
import { Activity, GitBranch, ShieldCheck, SquareTerminal, Wifi, WifiOff } from 'lucide-react'
import { Header, Projects, ProjectSwitch, type DialogName } from './Workspace'
import { pages, type Client } from './api/client'
import { useRead, useFeed, useCommands } from './api/hooks'
import type { Project, RunDetail, RunSummary } from './api/generated'
import { group, kst, type Group, type Tab } from './monitor'
import { Capacity } from './features/activity/Capacity'
import { CallTable } from './features/activity/Calls'
import { Detail } from './features/activity/Details'
import { readCalls } from './features/activity/read'
import { rowId, toRow, type Call } from './features/activity/model'
import { Costs, History, labels, NewRun, Notice, Panel, ReadError } from './features/runs/Panel'
import { Actions } from './features/tasks/actions'
import { Tasks, type Draft } from './features/tasks/Tasks'
import { Logs, type LogView } from './features/logs/Logs'
import { Review } from './features/review/Review'

const tabs = [
  ['calls', '호출', Activity],
  ['tasks', '작업', GitBranch],
  ['logs', '로그', SquareTerminal],
  ['review', '검증', ShieldCheck],
] as const

type Selection = {
  id: string
  tab: Tab
  task?: string
  attempt?: string
  candidate?: string
  call?: string
  filter: Group
  across?: boolean
}
function start(id: string): Selection {
  return { id, tab: 'calls', filter: 'active' }
}

export function Live({
  client,
  logout,
  expired,
}: {
  client: Client
  logout: () => void
  expired: () => void
}) {
  const feed = useFeed(client, expired)
  const snapshot = feed.snapshot
  const capacity = snapshot?.capacity
  const [view, set] = useState(start(''))
  const [dialog, open] = useState<DialogName>()
  const [page, show] = useState(1)
  const [narrow, resize] = useState(() => matchMedia('(width < 960px)').matches)
  const drafts = useRef(new Map<string, Draft>()).current
  const logs = useRef(new Map<string, LogView>()).current
  const stack = useRef<{ view: Selection; scroll: number; window: number; target: HTMLElement }[]>([])
  const { id, tab, filter, across } = view
  const version = feed.version(id)
  const accessible = snapshot?.runs ?? []
  const projects = useRead('projects', 0, (signal) => pages<Project>(client, 'projects', signal))
  const detail = useRead(id || undefined, version, (signal) => client.get<RunDetail>('runs/' + id, signal))
  const data = detail.data
  const others = across ? accessible.map((r) => r.run_id).filter((r) => r !== id) : []
  const calls = useRead(
    id && tab === 'calls' ? [id, ...others].join(',') : undefined,
    version + page + others.reduce((total, id) => total + feed.version(id), 0),
    (signal) => readCalls(client, id, others, page, signal),
  )
  const rows = calls.data?.items.map((c) => toRow(c, data?.tasks ?? [])) ?? []
  const selected = rows.find((c) => rowId(c) === view.call)
  const task = data?.tasks.find((t) => t.task_id === selected?.wire?.task_id)
  const display = (wire: RunSummary) => ({
    id: wire.run_id,
    goal: wire.goal,
    project: projects.data?.items.find((p) => p.project_id === wire.project_id)?.name ?? wire.project_id,
    wire,
  })
  const run = data && display(data.run)
  const runs = accessible.map(display)
  if (run && !runs.some((r) => r.id === run.id)) runs.push(run)

  useEffect(() => {
    const query = matchMedia('(width < 960px)')
    const width = () => resize(query.matches)
    function back() {
      const item = stack.current.pop()
      if (!item) return
      set(item.view)
      requestAnimationFrame(() => {
        const table = document.querySelector('.scrollTable')
        if (table) table.scrollTop = item.scroll
        window.scrollTo(0, item.window)
        item.target.focus({ preventScroll: true })
      })
    }
    query.addEventListener('change', width)
    window.addEventListener('popstate', back)
    return () => {
      query.removeEventListener('change', width)
      window.removeEventListener('popstate', back)
    }
  }, [])
  useEffect(() => {
    if (!id && accessible.length) {
      const first = accessible.reduce((a, b) => (BigInt(a.updated_ms) > BigInt(b.updated_ms) ? a : b))
      set(start(first.run_id))
    }
  }, [snapshot, id])
  useEffect(() => {
    function esc(e: KeyboardEvent) {
      if (e.key === 'Escape' && !document.querySelector('dialog[open]') && selected) close()
    }
    document.addEventListener('keydown', esc)
    return () => document.removeEventListener('keydown', esc)
  })
  function choose(id: string, candidate?: string) {
    set(candidate ? { ...start(id), tab: 'review', candidate } : start(id))
    open(undefined)
    show(1)
  }
  const commands = useCommands(client, feed.refresh, choose)
  function openCall(c: Call) {
    if (!selected || c.runId !== id) {
      stack.current.push({
        view,
        scroll: document.querySelector('.scrollTable')?.scrollTop ?? 0,
        window: window.scrollY,
        target: document.activeElement as HTMLElement,
      })
      history.pushState({ call: true }, '')
    }
    set({
      ...view,
      id: c.runId,
      tab: 'calls',
      call: rowId(c),
      task: c.wire?.task_id,
      attempt: c.wire?.attempt_id,
      filter: group(c),
      across: group(c) === 'waiting' && across,
    })
    if (narrow) window.scrollTo(0, 0)
  }
  function close() {
    if (stack.current.length && history.state?.call) history.back()
    else set({ ...view, call: undefined })
  }
  function switchTab(tab: Tab) {
    set({
      ...view,
      tab,
      call: undefined,
      candidate: tab === 'review' ? (data?.run.current_candidate_id ?? undefined) : undefined,
    })
  }
  function list(filter: Group, across = false) {
    set({ ...view, tab: 'calls', filter, across, call: undefined })
  }
  const online = feed.connection === 'live' && !capacity?.recovering
  const mayRun = client.permissions.includes('run')
  const known = accessible.find((r) => r.run_id === id)
  const enabled =
    feed.canAct(id) &&
    detail.fresh &&
    !commands.locked &&
    (!known || (!!data && BigInt(data.run.revision) >= BigInt(known.revision)))
  const controls = data && { detail: data, commands, enabled: enabled && mayRun }
  const warning =
    feed.connection === 'invalid'
      ? '계측 확인 필요 · 마지막 관측값입니다.'
      : feed.connection === 'offline'
        ? '연결 끊김 · 마지막 관측값입니다. 다시 연결하고 있습니다.'
        : feed.connection !== 'live'
          ? '변경된 상태를 확인하고 있습니다.'
          : capacity?.recovering
            ? '이전 호출과 비용을 대조하고 있습니다.'
            : undefined
  const now = Number(capacity?.observed_ms)
  const more = () => show((n) => n + 1)
  const pickTask = (task: string, attempt?: string) => set({ ...view, task, attempt })
  return (
    <>
      <a className="skip" href="#calls">
        호출 목록 바로가기
      </a>
      <Header
        open={open}
        home={() => list('active')}
        logout={logout}
        pending={snapshot?.pending_reviews.length ?? 0}
        create={online && mayRun && !commands.locked}
      />
      <main className={'live' + (narrow && selected && tab === 'calls' ? ' focusDetail' : '')}>
        {capacity ? (
          <Capacity
            frame={{ ...capacity, now, queued: BigInt(capacity.queued) }}
            clockLabel={kst(now) + ' KST'}
            warning={warning}
            actionLabel={id ? undefined : mayRun && online && !commands.locked ? '새 실행' : '실행 이력 보기'}
            info={
              <div className="connection">
                <span>
                  쓰기 {capacity.writers} · 검사 {capacity.checks_running}
                </span>
                {warning ? <WifiOff size={16} /> : <Wifi size={16} />} {warning ? '확인 중' : '연결됨'}
              </div>
            }
            inspect={(next) => {
              if (!id) {
                open(mayRun && online && !commands.locked ? 'new' : 'history')
                return
              }
              if (next === 'tasks') switchTab('tasks')
              else list(next)
              if (narrow) document.getElementById('calls')?.scrollIntoView()
            }}
          />
        ) : (
          <p className="empty" role="status">
            {feed.connection === 'offline' ? '연결 끊김 · 다시 연결하고 있습니다.' : '실행 상태 불러오는 중'}
          </p>
        )}
        {dialog !== 'new' && <Notice commands={commands} />}
        <ReadError read={projects} />
        {snapshot && (
          <div className="workspace">
            {run && (
              <aside className="side" aria-label="프로젝트 및 실행">
                <Projects runs={runs} run={run} select={(r) => choose(r.id)} />
              </aside>
            )}
            <section className="run" id="calls" aria-label="선택한 실행">
              <ReadError read={detail} />
              {run && data && controls ? (
                <>
                  <div className="runTitle">
                    <ProjectSwitch run={run} open={() => open('projects')} />
                    <h2 title={run.goal}>{run.goal}</h2>
                    <span className="stream">{labels[run.wire.state] ?? run.wire.state}</span>
                    <code title={id}>{id}</code>
                    <Actions {...controls} />
                  </div>
                  {run.wire.blocked_reason && (
                    <p className="queryScope warn">{label(run.wire.blocked_reason)}</p>
                  )}
                  <Costs run={run.wire} />
                  <div
                    className="tabs"
                    role="tablist"
                    aria-label="실행 상세"
                    onKeyDown={(e) => {
                      const idx = tabs.findIndex(([t]) => t === tab)
                      const next = (
                        { ArrowLeft: (idx + 3) % 4, ArrowRight: (idx + 1) % 4, Home: 0, End: 3 } as Record<
                          string,
                          number
                        >
                      )[e.key]
                      if (next === undefined) return
                      e.preventDefault()
                      switchTab(tabs[next][0])
                      document.getElementById(tabs[next][0] + '-tab')?.focus()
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
                        onClick={() => switchTab(key)}
                      >
                        <Icon size={16} />
                        {name}
                        {key === 'tasks' &&
                          !!data.pending_inputs.length &&
                          ' (' + data.pending_inputs.length + ')'}
                      </button>
                    ))}
                  </div>
                  <div role="tabpanel" id="panel" aria-labelledby={tab + '-tab'}>
                    {tab === 'calls' && (
                      <>
                        <ReadError read={calls} />
                        {calls.data ? (
                          <CallTable
                            key={id}
                            calls={rows}
                            runs={runs}
                            run={run}
                            now={now}
                            filter={filter}
                            across={!!across}
                            selected={view.call ?? null}
                            select={openCall}
                            change={list}
                            expand={() => list('waiting', !across)}
                            filterModel={(model) => {
                              if (selected && model && model !== selected.model)
                                set({ ...view, call: undefined })
                            }}
                            scopeLabel={
                              across
                                ? '실행 ' +
                                  calls.data.checked +
                                  '/' +
                                  (others.length + 1) +
                                  '개 확인' +
                                  (calls.data.partial || calls.data.more ? ' · 일부 조회' : '')
                                : undefined
                            }
                            footer={
                              <>
                                {calls.data.partial && (
                                  <button className="textButton" onClick={calls.retry}>
                                    일부 조회 실패 · 다시 조회
                                  </button>
                                )}
                                {calls.data.more && (
                                  <button
                                    className="textButton loadMore"
                                    disabled={!calls.fresh}
                                    onClick={more}
                                  >
                                    이전 기록 더 보기
                                  </button>
                                )}
                              </>
                            }
                          />
                        ) : (
                          !calls.error && <p className="empty">호출 내역 불러오는 중</p>
                        )}
                      </>
                    )}
                    {tab === 'tasks' && (
                      <Tasks
                        {...controls}
                        drafts={drafts}
                        client={client}
                        version={version}
                        selected={view.task}
                        attempt={view.attempt}
                        select={pickTask}
                        logs={(task, attempt) => set({ ...view, task, attempt, tab: 'logs' })}
                      />
                    )}
                    {tab === 'logs' && (
                      <Logs
                        key={id}
                        detail={data}
                        client={client}
                        views={logs}
                        version={version}
                        logVersion={feed.version}
                        selected={view.task}
                        attempt={view.attempt}
                        select={pickTask}
                      />
                    )}
                    {tab === 'review' && (
                      <Review
                        key={view.candidate ?? id}
                        {...controls}
                        enabled={enabled && client.permissions.includes('review')}
                        client={client}
                        version={version}
                        candidate={view.candidate}
                        latest={() => set({ ...view, candidate: data.run.current_candidate_id ?? undefined })}
                      />
                    )}
                  </div>
                </>
              ) : (
                !detail.error &&
                (id || !projects.data ? (
                  <p className="empty">실행 상태 불러오는 중</p>
                ) : (
                  <div className="empty">
                    <h2>
                      {projects.data.items.length
                        ? '진행 중인 실행이 없습니다.'
                        : '등록된 프로젝트가 없습니다.'}
                    </h2>
                    {!projects.data.items.length ? (
                      <>
                        <p>로컬 설정에서 저장소를 등록해 주세요.</p>
                        <button className="standard" onClick={projects.retry}>
                          다시 조회
                        </button>
                      </>
                    ) : !mayRun ? (
                      '읽기 전용 세션입니다.'
                    ) : (
                      <p>새 실행에서 프로젝트와 목표를 선택하세요.</p>
                    )}
                    <button className="textButton" onClick={() => open('history')}>
                      실행 이력 보기
                    </button>
                  </div>
                ))
              )}
            </section>
            {selected && tab === 'calls' && run && controls && (
              <Detail
                key={rowId(selected)}
                c={selected}
                run={run}
                calls={rows}
                now={now}
                mobile={narrow}
                close={close}
                select={openCall}
                show={switchTab}
              >
                {task &&
                  (task.current_attempt_id === selected.wire?.attempt_id ? (
                    <Actions {...controls} task={task} onlyCancel />
                  ) : (
                    <button
                      className="textButton"
                      onClick={() => set({ ...view, call: undefined, tab: 'tasks', attempt: undefined })}
                    >
                      현재 시도 보기
                    </button>
                  ))}
                {calls.data?.more && (
                  <button className="textButton" onClick={more}>
                    이전 기록 더 보기
                  </button>
                )}
              </Detail>
            )}
          </div>
        )}
      </main>
      {dialog === 'new' && (
        <NewRun
          client={client}
          commands={commands}
          projects={projects.data?.items ?? []}
          selected={data?.run.project_id}
          online={online && mayRun}
          close={() => open(undefined)}
        />
      )}
      {dialog && dialog !== 'new' && (
        <Panel
          title={{ projects: '프로젝트 및 실행', history: '실행 이력', reviews: '검토 대기' }[dialog]}
          close={() => open(undefined)}
        >
          {dialog === 'projects' && run && (
            <Projects compact runs={runs} run={run} select={(r) => choose(r.id)} />
          )}
          {dialog === 'history' && (
            <History client={client} projects={projects.data?.items ?? []} select={(id) => choose(id)} />
          )}
          {dialog === 'reviews' &&
            (snapshot?.pending_reviews.length ? (
              snapshot.pending_reviews.map((r) => (
                <button
                  key={r.candidate_id + ':' + r.check_id}
                  className="listRow"
                  onClick={() => choose(r.run_id, r.candidate_id)}
                >
                  <span>
                    {accessible.find((x) => x.run_id === r.run_id)?.goal ?? r.run_id}
                    <small>
                      {r.check_id} · {r.approval_round}회차
                    </small>
                  </span>
                </button>
              ))
            ) : (
              <p>검토 대기 중인 검사가 없습니다.</p>
            ))}
        </Panel>
      )}
    </>
  )
}
