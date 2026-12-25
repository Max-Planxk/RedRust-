import { createRoot } from 'react-dom/client'
import { useState, useEffect } from 'react'
import { Activity, ArrowRight, ChevronRight, Cpu, Layers3, LayoutDashboard, ListTodo, PanelLeft, Plus, RefreshCw, Server, X } from 'lucide-react'
import { useMonitor } from './hooks/useMonitor'
import { NewTask } from './components/NewTask'
import { Detail } from './components/Dialog'
import { Overview } from './pages/Overview'
import { Tasks } from './pages/Tasks'
import { Workers } from './pages/Workers'
import './styles.css'

const pages = [
  { name: 'Overview', slug: 'overview', icon: LayoutDashboard, component: Overview },
  { name: 'Tasks', slug: 'tasks', icon: ListTodo, component: Tasks },
  { name: 'Workers', slug: 'workers', icon: Cpu, component: Workers },
]

function App() {
  const [route, navigate] = useState(location.hash)
  const [collapsed, collapse] = useState(false)
  const [creating, create] = useState(false)
  const [selected, select] = useState<string>()
  const [notice, notify] = useState('')
  const { snapshot, stale, now, error, refresh } = useMonitor(selected)
  const [, slug, initial = ''] = route.split('/')
  const page = pages.find(p => p.slug === slug) ?? pages[0]
  const Page = page.component
  const live = snapshot && !stale
  const detail = snapshot?.detail?.id === selected ? snapshot?.detail : snapshot?.tasks.find(t => t.id === selected)
  useEffect(() => {
    function change() {
      navigate(location.hash)
      select(undefined)
      window.scrollTo(0, 0)
    }
    window.addEventListener('hashchange', change)
    return () => window.removeEventListener('hashchange', change)
  }, [])
  useEffect(() => {
    if (!notice) return
    const timer = setTimeout(() => notify(''), 6000)
    return () => clearTimeout(timer)
  }, [notice])
  return <div className={collapsed ? 'app collapsed' : 'app'}>
    <a className="skip" href="#content" onClick={e => { e.preventDefault(); document.getElementById('content')?.focus() }}>Skip navigation</a>
    <aside>
      <a href="#/overview" className="brand" aria-label="REDRUST Control Center">
        <span><Layers3 size={30} strokeWidth={2.4}/></span><b>REDRUST</b>
      </a>
      <nav aria-label="Main">
        <small>Workspace</small>
        {pages.map(({ name, slug, icon: Icon }) =>
          <a key={name} href={`#/${slug}`} title={name} aria-label={name} aria-current={page.name === name ? 'page' : undefined}>
            <Icon/><span>{name}</span>
          </a>)}
      </nav>
      <div className="backend" title="Coordinator readiness">
        <Server/><div>Coordinator<small>{live ? 'Backend ready' : stale ? 'Unavailable' : 'Checking'}</small></div>
        <i className={live ? 'good' : 'unknown'}/>
      </div>
    </aside>
    <div className="workspace">
      <header className="bar">
        <button className="icon collapse" aria-label="Toggle sidebar" aria-expanded={!collapsed} onClick={() => collapse(!collapsed)}><PanelLeft/></button>
        <span className="breadcrumb">Control Center <ChevronRight size={14}/> <b>{page.name}</b></span>
        <div className="sync">
          <span className={live ? 'live' : 'offline'}><i/>{live ? 'Live' : stale ? snapshot ? 'Stale' : 'Unavailable' : 'Connecting'}</span>
          {live && <span className="mobile-ready">Backend ready</span>}
          <span className="stamp">{snapshot ? `Updated ${new Date(snapshot.updated).toLocaleTimeString('en-GB')}` : 'Awaiting data'}</span>
          <button className="icon" aria-label="Refresh now" title="Refresh now" onClick={refresh}><RefreshCw/></button>
        </div>
      </header>
      <main id="content" tabIndex={-1}>
        <div className="heading"><h1>{page.name}</h1>
          <button className="primary" onClick={() => create(true)}><Plus/> New task</button>
        </div>
        {stale && <div role="alert" className="warning">
          {error || 'Waiting for refresh'}. {snapshot && 'Showing the last successful snapshot.'} Retrying automatically.
        </div>}
        {snapshot ? <Page key={route} tasks={snapshot.tasks} presence={snapshot.presence} onOpen={select} initial={initial}/> :
          !error && <div className="panel empty" role="status"><Activity/>Connecting to coordinator…</div>}
      </main>
    </div>
    {creating && <NewTask close={() => create(false)} created={task => {
      create(false); notify(task.id); refresh()
    }}/>}
    {selected && <Detail task={detail} stale={stale} now={now} close={() => select(undefined)}/>}
    {notice && <div role="status" className="toast">Task {notice.slice(0,8)} submitted
      <button disabled={!snapshot?.tasks.some(t => t.id === notice)} onClick={() => { select(notice); notify('') }}>View <ArrowRight/></button>
      <button className="icon" aria-label="Dismiss" onClick={() => notify('')}><X/></button>
    </div>}
  </div>
}
createRoot(document.getElementById('root')!).render(<App/>)
