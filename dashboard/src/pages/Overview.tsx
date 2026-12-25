import { ArrowUpRight, Cpu, Server } from 'lucide-react'
import { statuses, type Status, type Task, type WorkerPresence } from '../api'
import { Presence } from '../components/Presence'
import { icons, TaskTable } from '../components/TaskTable'
import { summarize } from '../model'

export function Overview({ tasks, presence, onOpen }: { tasks: Task[]; presence: WorkerPresence[]; onOpen: (id: string) => void }) {
  const { counts, workers, ready } = summarize(tasks, presence)
  const active = workers.filter(w => w.active.length).length
  const percent = (s: Status) => tasks.length ? counts[s] * 100 / tasks.length : 0
  const captions = {
    Pending: `${ready} ready · ${counts.delayed} delayed`,
    Running: active ? `Across ${active} worker${active === 1 ? '' : 's'}` : 'No active assignments',
    Succeeded: tasks.length ? `${+percent('Succeeded').toFixed(1)}% of total tasks` : 'No tasks yet',
    Failed: `${counts.exhausted} at attempt limit`,
  }
  const priority = { Running: 0, Pending: 1, Failed: 2, Succeeded: 3 }
  const sample = [...tasks].sort((a,b) => priority[a.status] - priority[b.status]).slice(0, 6)
  return <>
    <section className="metrics" aria-label="Task totals">
      {statuses.map(status => {
        const Icon = icons[status]
        return <a href={`#/tasks/${status}`} className={`panel metric ${status}`} key={status}>
          <div><span className="symbol"><Icon/></span>{status}</div>
          <strong>{counts[status]}</strong><small>{captions[status]}</small>
        </a>
      })}
    </section>
    <div className="split">
      <section className="panel">
        <header className="panel-head"><h2>Task distribution</h2></header>
        <div className="chart">
          <div className="ring">
            <svg viewBox="0 0 120 120" aria-hidden="true">
              <circle cx="60" cy="60" r="51" fill="none" stroke="#2b3039" strokeWidth="13"/>
              {statuses.map((s, i) => {
                const value = percent(s)
                const offset = statuses.slice(0,i).reduce((n,k) => n + percent(k), 0)
                const gap = value === 100 ? 0 : Math.min(0.7, value/3)
                return value > 0 && <circle key={s} className={s} cx="60" cy="60" r="51"
                  transform="rotate(-90 60 60)" fill="none" stroke="var(--tone)" strokeWidth="13"
                  pathLength="100" strokeDasharray={`${value-gap} ${100-value+gap}`} strokeDashoffset={-offset}/>
              })}
            </svg>
            <div><strong>{tasks.length}</strong><small>Total tasks</small></div>
          </div>
          <div className="legend">{statuses.map(s => <div key={s} className={s}>
            <i/>{s}<b>{counts[s]}</b><span>{tasks.length ? `${+percent(s).toFixed(1)}%` : '—'}</span>
          </div>)}</div>
        </div>
      </section>
      <section className="panel">
        <header className="panel-head"><h2>Observed workers <span className="count">{workers.length}</span></h2>
          <a href="#/workers">View all <ArrowUpRight/></a></header>
        {!workers.length ? <div className="empty"><Server/><strong>No observed workers</strong>Assignments will appear here.</div> :
          <div className="roster">{[...workers].sort((a,b) => b.active.length-a.active.length).slice(0,3).map(worker =>
            <a key={worker.id} href={`#/workers/${worker.id}`}>
              <span className="symbol"><Cpu/></span>
              <div><b className="mono">{worker.id}</b>
                <Presence heartbeat={worker.heartbeat}/></div>
              <span className={worker.active.length ? 'assigned' : 'muted'}>{worker.active.length} assigned</span>
            </a>)}</div>}
      </section>
    </div>
    <section className="panel">
      <header className="panel-head"><h2>Task queue</h2><a href="#/tasks">View all tasks <ArrowUpRight/></a></header>
      <TaskTable tasks={sample} onOpen={onOpen}/>
    </section>
  </>
}
