export const statuses = ['Pending', 'Running', 'Succeeded', 'Failed'] as const
export type Status = typeof statuses[number]
export interface WorkerPresence {
  worker_id: string
  last_seen_ms: number
  recently_seen: boolean
}
export type Failure = 'timed_out' | 'sum_overflow' | 'lease_expired'
export type Outcome =
  | { type: 'sum'; total: number }
  | { type: 'delay'; milliseconds: number }
  | { type: 'failed'; reason: Failure }
export interface Task {
  id: string
  status: Status
  attempts: number
  max_attempts: number
  timeout_ms: number
  worker_id: string | null
  result: Outcome | null
  lease_expires_at_ms: number | null
  retry_at_ms: number | null
  last_failure: Failure | null
}
export interface Submit {
  payload: { type: 'sum'; values: number[] } | { type: 'delay'; milliseconds: number }
  timeout_ms: number
  max_attempts: number
}

export class HttpError extends Error {
  constructor(readonly status: number, message: string) { super(message) }
}

async function request<T>(path: string, signal: AbortSignal, input?: Submit): Promise<T> {
  const response = await fetch(path, {
    signal: AbortSignal.any([signal, AbortSignal.timeout(5000)]),
    cache: 'no-store',
    ...(input && {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(input),
    }),
  })
  if (!response.ok) {
    const data = await response.json().catch(() => null)
    throw new HttpError(response.status, data?.error || `HTTP ${response.status}`)
  }
  return response.json()
}

export const api = {
  workers: async (signal: AbortSignal) => {
    try { return await request<WorkerPresence[]>('/workers', signal) }
    catch (error) {
      // Phase 6 coordinators only know about task assignments.
      if (error instanceof HttpError && error.status === 404) return []
      throw error
    }
  },
  health: (signal: AbortSignal) => request<{ ready: boolean }>('/health', signal),
  tasks: (signal: AbortSignal) => request<Task[]>('/tasks', signal),
  task: (id: string, signal: AbortSignal) => request<Task>(`/tasks/${encodeURIComponent(id)}`, signal),
  submit: (task: Submit, signal: AbortSignal) => request<Task>('/tasks', signal, task),
}

export function describeError(error: unknown) {
  if (error instanceof HttpError) {
    if (error.status === 503 && error.message !== 'task store full') return 'Task storage unavailable (503)'
    return `${error.message} (${error.status})`
  }
  return 'Coordinator unreachable or request timed out'
}
