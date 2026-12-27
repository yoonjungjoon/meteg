import { useCallback, useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Activity } from 'lucide-react'
import { Client } from './api/client'
import { Demo } from './Demo'
import { Live } from './Live'
import './styles.css'
import './live.css'

// The one-use credential never survives a reload, URL copy or navigation.
const demo = location.pathname === '/demo' || location.protocol === 'file:'
let code = new URLSearchParams(location.hash.slice(1)).get('code')
if (location.hash) history.replaceState(null, '', location.pathname)

function App() {
  const [message, setMessage] = useState(code ? 'Meteg에 연결 중' : '로컬 실행기에서 이 화면을 열어 주세요.')
  const [client, setClient] = useState<Client>()
  useEffect(() => () => client?.close(), [client])
  const expire = useCallback(() => {
    setClient(undefined)
    setMessage('연결 권한이 만료됐습니다. 로컬 실행기에서 다시 열어 주세요.')
  }, [])
  useEffect(() => {
    if (!code) return
    const connection = new Client(() => {
      connection.close()
      expire()
    })
    const promise = connection.connect(code)
    code = null
    let timer: number
    promise
      .then((session) => {
        setClient(connection)
        const check = () => {
          if (connection.signal.aborted) return
          const delay = BigInt(session.expires_ms) - BigInt(Date.now())
          if (delay <= 0n) {
            connection.close()
            expire()
          } else timer = window.setTimeout(check, Math.min(Number(delay), 60000))
        }
        check()
      })
      .catch(() => setMessage('접속 코드를 확인할 수 없습니다. 로컬 실행기에서 다시 열어 주세요.'))
    return () => {
      connection.close()
      clearTimeout(timer)
    }
  }, [expire])
  if (!client)
    return (
      <main className="connect">
        <h1>
          <Activity size={22} /> Meteg
        </h1>
        <p role="status">{message}</p>
        <p className="subtle">
          터미널에서 <code>meteg open</code>을 실행하면 이 창과 별개의 세션이 열립니다.
        </p>
      </main>
    )
  async function logout() {
    const current = client!
    setMessage('로그아웃 중')
    try {
      await current.logout()
      setMessage('이 창에서 로그아웃했습니다. 실행 중인 작업은 계속됩니다.')
    } catch {
      setMessage('이 창의 인증값을 지웠습니다. 서버의 세션 종료는 확인하지 못했습니다.')
    } finally {
      current.close()
      setClient(undefined)
    }
  }
  return <Live client={client} logout={logout} expired={expire} />
}
createRoot(document.getElementById('root')!).render(demo ? <Demo /> : <App />)
