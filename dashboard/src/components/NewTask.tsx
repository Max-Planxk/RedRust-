import { useEffect, useRef, useState, type FormEvent } from 'react'
import { Sigma, Timer } from 'lucide-react'
import { api, describeError, HttpError, type Task } from '../api'
import { validate, type Draft } from '../model'
import { Dialog } from './Dialog'

export function NewTask({ close, created }: { close: () => void; created: (task: Task) => void }) {
  const [draft, set] = useState<Draft>({ type: 'sum', values: '', delay: '1000', timeout: '5000', budget: '2' })
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const pending = useRef<AbortController | null>(null)
  useEffect(() => () => pending.current?.abort(), [])
  async function submit(event: FormEvent) {
    event.preventDefault()
    if (pending.current) return
    setError('')
    let input
    try { input = validate(draft) }
    catch (reason) { setError((reason as Error).message); return }
    const controller = new AbortController()
    pending.current = controller
    setBusy(true)
    try {
      created(await api.submit(input, controller.signal))
    } catch (reason) {
      if (!controller.signal.aborted) {
        setError(reason instanceof HttpError && reason.status < 500 ? describeError(reason)
          : `${describeError(reason)}. Check the task list before resubmitting.`)
      }
    } finally {
      pending.current = null
      setBusy(false)
    }
  }
  const field = (key: 'delay' | 'timeout' | 'budget', label: string, max: number) =>
    <label>{label}<input type="number" min="1" max={max} value={draft[key]}
      onChange={e => set({ ...draft, [key]: e.target.value })}/></label>
  return <Dialog title="New task" close={close} locked={busy}>
    <form onSubmit={submit} noValidate>
      <fieldset disabled={busy}>
        <legend>Task type</legend>
        <div className="pair">
          {(['sum', 'delay'] as const).map(type =>
            <button key={type} type="button" aria-pressed={draft.type === type}
              onClick={() => { set({ ...draft, type }); setError('') }}>
              {type === 'sum' ? <><Sigma/> Sum</> : <><Timer/> Delay</>}
            </button>)}
        </div>
        {draft.type === 'sum' ? <label>Values
          <textarea maxLength={16000} placeholder="12, -2, 32" value={draft.values}
            onChange={e => set({ ...draft, values: e.target.value })}/>
          <small>1–1,000 comma-separated integers, each within ±1,000,000.</small>
        </label> : field('delay', 'Delay (ms)', 60000)}
        <div className="pair">{field('timeout', 'Timeout (ms)', 60000)}{field('budget', 'Maximum attempts', 10)}</div>
        {error && <div role="alert" className="warning">{error}</div>}
        <footer><button type="button" onClick={close}>Cancel</button>
          <button className="primary" type="submit">{busy ? 'Submitting…' : 'Submit task'}</button></footer>
      </fieldset>
    </form>
  </Dialog>
}
