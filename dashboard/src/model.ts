import type { Failure, Outcome, Status, Submit, Task, WorkerPresence } from './api'

export type Filter = Status | 'All' | 'Ready' | 'Delayed'
export function filterTasks(tasks: Task[], query: string, filter: Filter) {
  const term = query.trim().toLowerCase()
  return tasks.filter(t => {
    const matches = filter === 'All' || t.status === filter ||
      (t.status === 'Pending' && (t.retry_at_ms === null ? 'Ready' : 'Delayed') === filter)
    return matches && (t.id.toLowerCase().includes(term) || t.worker_id?.toLowerCase().includes(term))
  })
}

export function summarize(tasks: Task[], presence: WorkerPresence[] = []) {
  const counts = { Pending: 0, Running: 0, Succeeded: 0, Failed: 0, delayed: 0, exhausted: 0 }
  const workers = new Map<string, Task[]>()
  const registry = new Map(presence.map(p => [p.worker_id, p]))
  for (const id of registry.keys()) workers.set(id, [])
  for (const task of tasks) {
    counts[task.status]++
    if (task.status === 'Pending' && task.retry_at_ms !== null) counts.delayed++
    if (task.status === 'Failed' && task.attempts === task.max_attempts) counts.exhausted++
    if (task.worker_id) {
      const group = workers.get(task.worker_id) ?? []
      group.push(task)
      workers.set(task.worker_id, group)
    }
  }
  return {
    counts, ready: counts.Pending - counts.delayed,
    workers: [...workers].sort(([a], [b]) => a.localeCompare(b)).map(([id, records]) => ({
      id, records, heartbeat: registry.get(id), active: records.filter(t => t.status === 'Running'),
      succeeded: records.filter(t => t.status === 'Succeeded').length,
      failed: records.filter(t => t.status === 'Failed').length,
    })),
  }
}

export const reasons: Record<Failure, string> = {
  timed_out: 'Timed out', lease_expired: 'Lease expired', sum_overflow: 'Sum overflow',
}
export function resultText(result: Outcome | null) {
  if (!result) return '—'
  switch (result.type) {
    case 'sum': return `Sum: ${result.total}`
    case 'delay': return `Delay: ${result.milliseconds} ms`
    case 'failed': return reasons[result.reason]
  }
}
export function countdown(at: number, now: number) {
  return at > now ? `~${Math.ceil((at - now) / 1000)}s left` : 'Deadline reached'
}

export interface Draft {
  type: 'sum' | 'delay'
  values: string
  delay: string
  timeout: string
  budget: string
}
function integer(raw: string, min: number, max: number, name: string) {
  const n = Number(raw)
  if (!/^-?\d+$/.test(raw.trim()) || n < min || n > max)
    throw new Error(`${name} must be an integer from ${min} to ${max}.`)
  return n
}
export function validate(draft: Draft): Submit {
  let payload: Submit['payload']
  if (draft.type === 'sum') {
    const parts = draft.values.split(',')
    if (parts.length > 1000 || parts.some(p => !p.trim()))
      throw new Error('Enter 1 to 1,000 comma-separated integers.')
    payload = { type: 'sum', values: parts.map(v => integer(v, -1000000, 1000000, 'Each value')) }
  } else {
    payload = { type: 'delay', milliseconds: integer(draft.delay, 1, 60000, 'Delay') }
  }
  return {
    payload, timeout_ms: integer(draft.timeout, 1, 60000, 'Timeout'),
    max_attempts: integer(draft.budget, 1, 10, 'Maximum attempts'),
  }
}
