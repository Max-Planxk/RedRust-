import type { WorkerPresence } from '../api'

export function Presence({ heartbeat }: { heartbeat?: WorkerPresence }) {
  if (!heartbeat) return <small>No recent heartbeat on record</small>
  const date = new Date(heartbeat.last_seen_ms)
  return <small className="presence">
    <strong className={heartbeat.recently_seen ? 'recent' : 'stale'}>
      {heartbeat.recently_seen ? 'Recently seen' : 'Stale'}
    </strong>
    {' · Last seen '}
    <time dateTime={date.toISOString()} title={date.toLocaleString()}>
      {date.toLocaleTimeString('en-GB')}
    </time>
  </small>
}
