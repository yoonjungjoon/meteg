import {
  ArrowRight,
  ChevronDown,
  CircleCheck,
  FlaskConical,
  Pause,
  Play,
  RotateCcw,
  TriangleAlert,
} from 'lucide-react'
import { DURATION, type Scenario } from '../../simulation'
import { clock, explain, scenarios, type Frame } from '../../monitor'

interface Replay {
  scenario: Scenario
  elapsed: number
  playing: boolean
  choose: (s: Scenario) => void
  play: () => void
  seek: (ms: number) => void
}
interface Props {
  frame: Frame
  replay?: Replay
  info?: React.ReactNode
  clockLabel?: string
  warning?: string
  actionLabel?: string
  inspect: (view: 'active' | 'waiting' | 'tasks') => void
}

export function Capacity({ frame, replay, info, clockLabel, warning, actionLabel, inspect }: Props) {
  const { occupied, streaming, sending, queued, target, now } = frame
  const parts = [
    ['open', '열린 응답', streaming],
    ['other', '그 외 전송', sending - streaming],
    ['held', '기타 점유', occupied - sending],
    ['free', '빈자리', 16 - occupied],
  ] as const
  const filled = parts.flatMap(([type, , n]) => Array<string>(n).fill(type))
  const reduce = occupied > target
  const view = reduce ? 'active' : queued ? 'waiting' : occupied ? 'active' : 'tasks'
  const action = reduce
    ? '점유 내역 보기'
    : queued
      ? '대기 호출 찾기'
      : occupied
        ? '진행 중 보기'
        : '작업 보기'
  return (
    <section className="capacity" aria-label="데몬 전체 모델 전송">
      <div className="capacityTop">
        <div className="totals">
          <h1>모델 전송</h1>
          <span className="primaryMetric">
            <b>{sending}</b>
            <span>/ 16</span>
          </span>
          <span className="divider" />
          <span>
            점유 <b>{occupied}</b>
          </span>
          <span>
            대기 <b className={queued ? 'warn' : ''}>{queued}</b>
          </span>
          <span>
            목표 <b>{target}</b>
          </span>
        </div>
        {replay ? <Player {...replay} /> : info}
      </div>
      <div
        className="gauge"
        role="img"
        aria-label={`모델 전송 ${sending}/16, 목표 ${target}, 대기 ${queued}건, ${parts.map(([, name, n]) => name + ' ' + n).join(', ')}`}
      >
        {[0, 4, 8, 12].map((start) => (
          <div key={start} className="quartet">
            {filled.slice(start, start + 4).map((kind, i) => (
              <span key={i} className={`piece ${kind}`} />
            ))}
          </div>
        ))}
        {target < 16 && <span className="targetLine" style={{ left: (target / 16) * 100 + '%' }} />}
      </div>
      <div className="meterBottom">
        <ul className="legend">
          {parts.map(([kind, name, n]) => (
            <li key={kind}>
              <i className={`piece ${kind}`} />
              {name} <b>{n}</b>
            </li>
          ))}
        </ul>
        <div className="observed">
          <span>데몬 전체</span>
          <time>{clockLabel ?? clock(now) + ' KST'}</time>
        </div>
      </div>
      <div className={`diagnosis ${warning || queued || occupied > target ? 'congested' : ''}`}>
        {warning || queued || occupied > target ? <TriangleAlert size={17} /> : <CircleCheck size={17} />}
        <span>{warning ?? explain(frame)}</span>
        <button className="investigate" onClick={() => inspect(view)}>
          {actionLabel ?? action}
          <ArrowRight size={16} />
        </button>
      </div>
    </section>
  )
}

function durationLabel(ms: number) {
  return Math.floor(ms / 1000) + '초'
}

function Player({ scenario, elapsed, playing, choose, play, seek }: Replay) {
  const finished = elapsed >= DURATION
  const state = playing ? '일시정지' : finished ? '다시 재생' : '재생'
  return (
    <div className="player">
      <label className="selectBox">
        <FlaskConical size={16} />
        <span className="demoLabel">시뮬레이션</span>
        <strong>{scenarios[scenario]}</strong>
        <ChevronDown size={15} />
        <select
          aria-label="시뮬레이션 상황"
          value={scenario}
          onChange={(e) => choose(e.target.value as Scenario)}
        >
          {Object.entries(scenarios).map(([key, value]) => (
            <option key={key} value={key}>
              {key} · {value}
            </option>
          ))}
        </select>
      </label>
      <button className="standard play" aria-label={state} onClick={play}>
        {playing ? <Pause size={14} fill="currentColor" /> : <Play size={14} fill="currentColor" />}
        {state}
      </button>
      <label className="scrub">
        <input
          type="range"
          min={0}
          max={DURATION}
          value={elapsed}
          step={250}
          onChange={(e) => seek(e.target.valueAsNumber)}
          style={{ backgroundSize: (elapsed / DURATION) * 100 + '% 4px, 100% 4px' }}
          aria-label="시뮬레이션 재생 위치"
          aria-valuetext={durationLabel(elapsed)}
        />
        <span>{durationLabel(elapsed)} / 30초</span>
      </label>
      <button
        className="iconButton replay"
        aria-label="처음으로"
        title="처음으로"
        onClick={() => choose(scenario)}
      >
        <RotateCcw size={17} />
      </button>
    </div>
  )
}
