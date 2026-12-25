import { Cpu, Server } from 'lucide-react'
import type { Task, WorkerPresence } from '../api'
import { Presence } from '../components/Presence'
import { summarize } from '../model'
import { TaskTable } from '../components/TaskTable'

export function Workers({ tasks, presence, onOpen, initial }: {
  tasks: Task[]; presence: WorkerPresence[]; onOpen: (id: string) => void; initial: string
}) {
  const { workers } = summarize(tasks, presence)
  return <>
    <p className="explain">Heartbeats become stale after 10 seconds and expire after a minute. A recent heartbeat does not guarantee availability. Task records remain after presence expires.</p>
    {!workers.length && <div className="panel empty"><Server/><strong>No observed workers</strong>Waiting for heartbeats or task assignments.</div>}
    {workers.map(w => <details className="panel worker" key={w.id} open={initial === w.id || workers.length === 1}>
      <summary>
        <Cpu/><div><b className="mono">{w.id}</b><Presence heartbeat={w.heartbeat}/></div>
        <span>{w.active.length} active assignment{w.active.length === 1 ? '' : 's'}</span>
        <span>{w.succeeded} succeeded · {w.failed} failed</span>
      </summary>
      {w.records.length ? <TaskTable onOpen={onOpen} tasks={[...w.active, ...w.records.filter(t => t.status !== 'Running')]}/> :
        <p className="no-records">No retained task assignments.</p>}
    </details>)}
  </>
}
