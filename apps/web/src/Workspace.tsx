import { useEffect, useRef, useState } from 'react'
import {
  Activity,
  ChevronDown,
  ChevronRight,
  ClipboardCheck,
  Clock3,
  Folder,
  FolderOpen,
  History,
  Moon,
  LogOut,
  PanelLeft,
  Play,
  Plus,
  Search,
  Sun,
  X,
} from 'lucide-react'
import type { Call, Run, Scenario } from './simulation'
import type { Run as DisplayRun } from './features/activity/model'
import { clock, group, scenarios } from './monitor'
import { Empty, Status } from './features/activity/Calls'

export type DialogName = 'reviews' | 'history' | 'new' | 'projects'
export const reviews = [
  { runId: 'run-41', name: '정산 결과의 반올림 기준 검토' },
  { runId: 'run-39', name: '필터 회귀 테스트 결과 검토' },
]
export function Header({
  open,
  home,
  pending = reviews.length,
  logout,
  create = true,
}: {
  open: (name: DialogName) => void
  home: () => void
  pending?: number
  logout?: () => void
  create?: boolean
}) {
  const [dark, setDark] = useState(() => matchMedia('(prefers-color-scheme: dark)').matches)
  useEffect(() => {
    document.documentElement.dataset.theme = dark ? 'dark' : 'light'
  }, [dark])
  return (
    <header className="topbar">
      <button className="brand" onClick={home} aria-label="Meteg 호출 현황">
        <svg viewBox="0 0 36 32" width="34" height="32" fill="currentColor" aria-hidden="true">
          <path d="M1 27V5a2 2 0 0 1 2-2h4a2 2 0 0 1 1.6.8L18 16.4 27.4 3.8A2 2 0 0 1 29 3h4a2 2 0 0 1 2 2v22a2 2 0 0 1-2 2h-5V14.5L18.8 27a1 1 0 0 1-1.6 0L8 14.5V29H3a2 2 0 0 1-2-2Z" />
        </svg>
        Meteg
      </button>
      <nav className="mainNav" aria-label="주요 화면">
        <button aria-current="page" onClick={home}>
          <Activity />
          호출 현황
        </button>
        <button onClick={() => open('reviews')}>
          <ClipboardCheck />
          검토 대기 <span className="count">{pending}</span>
        </button>
        <button onClick={() => open('history')}>
          <History />
          실행 이력
        </button>
      </nav>
      <div className="appTools">
        <button
          className="iconButton mode"
          onClick={() => setDark(!dark)}
          title={dark ? '밝은 모드' : '어두운 모드'}
          aria-label={dark ? '밝은 모드' : '어두운 모드'}
        >
          {dark ? <Sun size={19} /> : <Moon size={18} />}
        </button>
        {logout && (
          <button className="iconButton" title="로그아웃" aria-label="로그아웃" onClick={logout}>
            <LogOut size={18} />
          </button>
        )}
        <button className="primary" disabled={!create} onClick={() => open('new')}>
          <Plus size={17} />새 실행
        </button>
      </div>
    </header>
  )
}

export function Projects<T extends DisplayRun>({
  runs,
  run,
  select,
  compact = false,
}: {
  runs: T[]
  run: T
  select: (run: T) => void
  compact?: boolean
}) {
  const [collapsed, setCollapsed] = useState<string[]>([])
  const [searching, setSearching] = useState(false)
  const [query, setQuery] = useState('')
  const matches = runs.filter((r) =>
    (r.project + ' ' + r.goal).toLowerCase().includes(query.trim().toLowerCase()),
  )
  const projects = Array.from(new Set(matches.map((r) => r.project)))
  useEffect(() => setCollapsed((old) => old.filter((item) => item !== run.project)), [run.project])
  return (
    <div className="projects">
      {!compact && (
        <div className="between projectHead">
          <h2>프로젝트</h2>
          <button
            className="iconButton"
            aria-label="프로젝트 검색"
            title="프로젝트 검색"
            aria-expanded={searching}
            onClick={() => {
              setSearching(!searching)
              setQuery('')
            }}
          >
            {searching ? <X size={16} /> : <Search size={16} />}
          </button>
        </div>
      )}
      {(searching || compact) && (
        <input
          autoFocus={searching}
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="프로젝트 또는 실행 검색"
          aria-label="프로젝트 또는 실행 검색"
        />
      )}
      {!matches.length && <Empty>검색 결과가 없습니다.</Empty>}
      {projects.map((project) => {
        const expanded = !collapsed.includes(project) || !!query
        const subset = matches.filter((r) => r.project === project)
        return (
          <div className="project" key={project}>
            <button
              className="projectToggle"
              aria-expanded={expanded}
              disabled={!!query}
              onClick={() =>
                setCollapsed(
                  expanded ? [...collapsed, project] : collapsed.filter((item) => item !== project),
                )
              }
            >
              {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              {expanded ? <FolderOpen size={17} /> : <Folder size={17} />}
              {project}
            </button>
            {expanded && (
              <div className="runList">
                {subset.map((item) => (
                  <button
                    key={item.id}
                    aria-current={item.id === run.id || undefined}
                    onClick={() => select(item)}
                  >
                    <span className="runMark" />
                    <span>{item.goal}</span>
                  </button>
                ))}
              </div>
            )}
          </div>
        )
      })}
    </div>
  )
}

const dialogTitles = {
  new: '새 실행',
  reviews: '검토 대기',
  history: '실행 이력',
  projects: '프로젝트 및 실행',
}
interface OverlayProps {
  name: DialogName
  close: () => void
  runs: Run[]
  run: Run
  calls: Call[]
  scenario: Scenario
  review: (run: Run) => void
  select: (run: Run) => void
  start: (scenario: Scenario, run: Run) => void
  openCall: (c: Call) => void
}
export function Overlay({
  name,
  close,
  runs,
  run,
  calls,
  scenario,
  review,
  select,
  start,
  openCall,
}: OverlayProps) {
  const dialog = useRef<HTMLDialogElement>(null)
  const [sample, setSample] = useState(scenario)
  const [runId, setRunId] = useState(run.id)
  const [scope, setScope] = useState('')
  useEffect(() => {
    const d = dialog.current!
    d.showModal()
    return () => d.close()
  }, [])
  const past = calls
    .filter((c) => group(c) === 'ended' && (!scope || scope === c.runId))
    .sort((a, b) => b.endAt! - a.endAt!)
  return (
    <dialog
      ref={dialog}
      aria-labelledby="overlayHeading"
      onCancel={close}
      onClick={(e) => {
        if (e.target === dialog.current) close()
      }}
    >
      <div className="dialogContent">
        <div className="between">
          <h2 id="overlayHeading">{dialogTitles[name]}</h2>
          <button className="iconButton" aria-label="닫기" onClick={close}>
            <X size={19} />
          </button>
        </div>
        {name === 'projects' && <Projects runs={runs} run={run} select={select} compact />}
        {name === 'reviews' && (
          <>
            <p>시뮬레이션에서 검토를 기다리는 검사 {reviews.length}건입니다.</p>
            {reviews.map((item) => {
              const r = runs.find((r) => r.id === item.runId)!
              return (
                <button key={r.id} className="listRow" onClick={() => review(r)}>
                  <ClipboardCheck size={17} />
                  <span>
                    {item.name}
                    <small>
                      {r.project} · {r.goal}
                    </small>
                  </span>
                  <ChevronRight size={16} />
                </button>
              )
            })}
          </>
        )}
        {name === 'history' && (
          <>
            <p>현재 시뮬레이션에서 종료된 호출을 최신순으로 표시합니다.</p>
            <select aria-label="이력 실행 범위" onChange={(e) => setScope(e.target.value)} value={scope}>
              <option value="">모든 실행</option>
              {runs.map((r) => (
                <option key={r.id} value={r.id}>
                  {r.project} · {r.goal}
                </option>
              ))}
            </select>
            {past.map((c) => (
              <button key={c.id} className="listRow" onClick={() => openCall(c)}>
                <Clock3 size={15} />
                <span>
                  {c.task}
                  <small>
                    {c.runId} · {clock(c.endAt!)} KST
                  </small>
                </span>
                <Status call={c} />
                <ChevronRight size={16} />
              </button>
            ))}
            {!past.length && <Empty>이 실행에서 종료된 호출이 없습니다.</Empty>}
          </>
        )}
        {name === 'new' && (
          <form
            onSubmit={(e) => {
              e.preventDefault()
              start(
                sample,
                runs.find((r) => r.id === runId)!,
              )
            }}
          >
            <p>
              예시 작업과 병목 상황을 선택하면 30초 분량의 시뮬레이션을 처음부터 재생합니다. 실제 모델
              호출이나 비용은 발생하지 않습니다.
            </p>
            <label>
              프로젝트와 작업
              <select value={runId} onChange={(e) => setRunId(e.target.value)}>
                {runs.map((r) => (
                  <option key={r.id} value={r.id}>
                    {r.project} · {r.goal}
                  </option>
                ))}
              </select>
            </label>
            <label>
              시뮬레이션 상황
              <select value={sample} onChange={(e) => setSample(e.target.value as Scenario)}>
                {Object.entries(scenarios).map(([key, title]) => (
                  <option key={key} value={key}>
                    {key} · {title}
                  </option>
                ))}
              </select>
            </label>
            <div className="dialogActions">
              <button type="button" className="standard" onClick={close}>
                취소
              </button>
              <button className="primary">
                <Play size={15} />
                시뮬레이션 시작
              </button>
            </div>
          </form>
        )}
      </div>
    </dialog>
  )
}

export function ProjectSwitch({ open, run }: { open: () => void; run: DisplayRun }) {
  return (
    <button className="runSwitch standard" onClick={open}>
      <PanelLeft size={16} />
      {run.project}
      <ChevronDown size={14} />
    </button>
  )
}
