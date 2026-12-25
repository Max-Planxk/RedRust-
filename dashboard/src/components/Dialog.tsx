import { useEffect, useRef, type ReactNode } from 'react'
import { X } from 'lucide-react'
import type { Task } from '../api'
import { countdown, reasons, resultText } from '../model'
import { Badge } from './TaskTable'

export function Dialog({ title, close, children, locked }: {
  title: string; close: () => void; children: ReactNode; locked?: boolean
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const element = ref.current!
    element.showModal()
    return () => element.close()
  }, [])
  return <dialog ref={ref} aria-labelledby="modal-title"
    onCancel={event => { event.preventDefault(); if (!locked) close() }}
    onClick={event => { if (!locked && event.target === ref.current) close() }}>
    <div>
      <header className="panel-head"><h2 id="modal-title">{title}</h2>
        <button className="icon" aria-label="Close" disabled={locked} onClick={close}><X/></button>
      </header>
      {children}
    </div>
  </dialog>
}

export function Detail({ task, now, stale, close }: {
  task?: Task; now: number; stale: boolean; close: () => void
}) {
  const deadline = (at: number | null) => at === null ? '—' :
    <>{new Date(at).toLocaleString()}<small>{!stale && countdown(at, now)}</small></>
  return <Dialog title="Task details" close={close}>
    {stale && <div className="warning">Stale data · Refresh unavailable</div>}
    {!task ? <div className="empty">Task unavailable</div> : <div className="details">
      <code>{task.id}</code>
      <dl>
        <dt>Status</dt><dd><Badge status={task.status}/></dd>
        <dt>Worker</dt><dd className="mono">{task.worker_id ?? 'Unassigned'}</dd>
        <dt>Attempts</dt><dd>{task.attempts} / {task.max_attempts}</dd>
        <dt>Timeout</dt><dd>{task.timeout_ms} ms</dd>
        <dt>Lease expiry</dt><dd>{deadline(task.lease_expires_at_ms)}</dd>
        <dt>Retry eligibility</dt><dd>{deadline(task.retry_at_ms)}</dd>
        <dt>Last failure</dt><dd>{task.last_failure ? reasons[task.last_failure] : '—'}</dd>
        <dt>Result</dt><dd>{resultText(task.result)}</dd>
      </dl>
      <p>Local time. Countdown estimates use this browser’s clock and may differ from the coordinator or Redis clock.</p>
    </div>}
  </Dialog>
}
