import { useEffect, useRef, useState } from 'react'
import { api, describeError, HttpError, type Task, type WorkerPresence } from '../api'
import { poll } from './poll'

interface Snapshot {
  presence: WorkerPresence[]
  tasks: Task[]
  detail?: Task
  updated: number
}

export function useMonitor(selected?: string) {
  const [snapshot, setSnapshot] = useState<Snapshot>()
  const [error, setError] = useState('')
  const [now, setNow] = useState(Date.now)
  const loop = useRef<ReturnType<typeof poll> | null>(null)
  useEffect(() => {
    const tick = () => setNow(Date.now())
    const interval = setInterval(tick, 1000)
    document.addEventListener('visibilitychange', tick)
    return () => {
      clearInterval(interval)
      document.removeEventListener('visibilitychange', tick)
    }
  }, [])
  useEffect(() => {
    const runner = poll(async signal => {
      if (!(await api.health(signal)).ready) throw new HttpError(503, 'Not ready')
      const tasks = await api.tasks(signal)
      const presence = await api.workers(signal)
      let detail: Task | undefined
      if (selected && tasks.some(t => t.id === selected)) {
        detail = await api.task(selected, signal)
        tasks[tasks.findIndex(t => t.id === selected)] = detail
      }
      if (signal.aborted) return
      const updated = Date.now()
      setNow(updated)
      setSnapshot({ tasks, detail, presence, updated })
      setError('')
    }, reason => setError(describeError(reason)))
    loop.current = runner
    return runner.stop
  }, [selected])
  const stale = !!error || (!!snapshot && now - snapshot.updated > 4000)
  return { snapshot, now, error, stale, refresh: () => void loop.current?.refresh() }
}
