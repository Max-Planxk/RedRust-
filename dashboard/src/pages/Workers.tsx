import { Cpu, Server } from 'lucide-react'
import type { Task } from '../api'
import { summarize } from '../model'
import { TaskTable } from '../components/TaskTable'

export function Workers({ tasks, onOpen, initial }: {
  tasks: Task[]; onOpen: (id: string) => void; initial: string
}) {
  const { workers } = summarize(tasks)
  return <>
    <p className="explain">Observed worker IDs come from current assignments and retained results. Workers do not send heartbeats, so availability is unknown.</p>
    {!workers.length && <div className="panel empty"><Server/><strong>No observed workers</strong>Waiting for task assignments.</div>}
    {workers.map(w => <details className="panel worker" key={w.id} open={initial === w.id || workers.length === 1}>
      <summary>
        <Cpu/><b className="mono">{w.id}</b>
        <span>{w.active.length} active assignment{w.active.length === 1 ? '' : 's'}</span>
        <span>{w.succeeded} succeeded · {w.failed} failed</span>
      </summary>
      <TaskTable onOpen={onOpen} tasks={[...w.active, ...w.records.filter(t => t.status !== 'Running')]}/>
    </details>)}
  </>
}
