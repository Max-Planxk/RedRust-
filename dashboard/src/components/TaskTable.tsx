import { ChevronRight, CircleCheck, CircleDashed, CircleX, Loader, Inbox } from 'lucide-react'
import type { Status, Task } from '../api'
import { resultText } from '../model'

export const icons = { Pending: CircleDashed, Running: Loader, Succeeded: CircleCheck, Failed: CircleX }

export function Badge({ status }: { status: Status }) {
  const Icon = icons[status]
  return <span className={`badge ${status}`}><Icon size={14}/>{status}</span>
}

export function TaskTable({ tasks, onOpen, filtered = false }: {
  tasks: Task[]; onOpen: (id: string) => void; filtered?: boolean
}) {
  if (!tasks.length) return <div className="empty">
    <Inbox size={26}/><strong>{filtered ? 'No matching tasks' : 'No tasks yet'}</strong>
    {filtered ? 'Try a different search or status.' : 'Submit a task to start monitoring.'}
  </div>
  return <table className="tasks">
    <thead><tr><th>Task ID</th><th>Status</th><th>Worker</th><th>Attempts</th><th>Timeout</th><th>Result</th><th aria-label="Open"/></tr></thead>
    <tbody>{tasks.map(task => <tr key={task.id} onClick={() => onOpen(task.id)}>
      <td><button className="id" title={task.id} aria-label={`Open task ${task.id}`}>{task.id.slice(0, 8)}</button></td>
      <td><Badge status={task.status}/>{task.retry_at_ms !== null && <small>Delayed</small>}</td>
      <td className="mono">{task.worker_id ?? '—'}</td>
      <td>{task.attempts} <span className="muted">/ {task.max_attempts}</span></td>
      <td>{task.timeout_ms.toLocaleString()} ms</td>
      <td>{resultText(task.result)}</td>
      <td><ChevronRight size={16}/></td>
    </tr>)}</tbody>
  </table>
}
