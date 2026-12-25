import test from 'node:test'
import assert from 'node:assert/strict'
import { api, describeError, HttpError, type Task } from '../src/api'
import { countdown, filterTasks, resultText, summarize, validate, type Draft } from '../src/model'
import { poll } from '../src/hooks/poll'

const fresh: Task = {
  id: 'abcd', status: 'Pending', attempts: 0, max_attempts: 2, timeout_ms: 1000,
  worker_id: null, result: null, lease_expires_at_ms: null, retry_at_ms: null, last_failure: null,
}
const tasks: Task[] = [
  fresh, { ...fresh, id: 'bbbb', retry_at_ms: 200, attempts: 1, last_failure: 'timed_out' },
  { ...fresh, id: 'cccc', attempts: 2, worker_id: 'alpha', status: 'Running', lease_expires_at_ms: 1000 },
  { ...fresh, id: 'dddd', attempts: 1, worker_id: 'alpha', status: 'Succeeded', result: { type: 'sum', total: 3 } },
  { ...fresh, id: 'eeee', attempts: 2, worker_id: 'beta', status: 'Failed', result: { type: 'failed', reason: 'timed_out' } },
]
const draft: Draft = { type: 'sum', values: '12, -2, 32', delay: '100', timeout: '60000', budget: '10' }

test('counts actual statuses and splits pending without inferring eligibility from local time', () => {
  const { counts, ready } = summarize(tasks)
  assert.deepEqual(counts, { Pending: 2, Running: 1, Succeeded: 1, Failed: 1, delayed: 1, exhausted: 1 })
  assert.equal(ready, 1)
  assert.deepEqual(summarize([]).workers, [])
})
test('observed workers include retained outcomes and only current assignments', () => {
  const { workers } = summarize(tasks)
  assert.deepEqual(workers.map(w => [w.id,w.active.length,w.succeeded,w.failed]), [['alpha',1,1,0],['beta',0,0,1]])
})
test('presence joins task history by ID without inventing assignments or freshness', () => {
  const {workers} = summarize(tasks, [
    {worker_id:'alpha',last_seen_ms:1,recently_seen:false},
    {worker_id:'idle',last_seen_ms:2,recently_seen:true},
  ])
  assert.deepEqual(workers.map(w => [w.id,w.active.length,w.heartbeat?.recently_seen]),
    [['alpha',1,false],['beta',0,undefined],['idle',0,true]])
})
test('search by ID or worker composes with each filter', () => {
  assert.deepEqual(filterTasks(tasks, ' ALPh ', 'Running'), [tasks[2]])
  assert.deepEqual(filterTasks(tasks, 'abcd', 'All'), [fresh])
  assert.deepEqual(filterTasks(tasks, '', 'Delayed'), [tasks[1]])
  assert.deepEqual(filterTasks(tasks, '', 'Ready'), [fresh])
  assert.deepEqual(filterTasks(tasks, 'beta', 'Succeeded'), [])
})
test('typed results and countdowns', () => {
  assert.equal(resultText(tasks[3].result), 'Sum: 3')
  assert.equal(resultText(tasks[4].result), 'Timed out')
  assert.equal(resultText({type: 'delay', milliseconds: 8}), 'Delay: 8 ms')
  assert.equal(countdown(1900, 200), '~2s left')
  assert.equal(countdown(1900, 1900), 'Deadline reached')
})
test('constructs exact submit DTOs', () => {
  assert.deepEqual(validate(draft), {payload: {type: 'sum',values:[12,-2,32]}, timeout_ms:60000,max_attempts:10})
  assert.deepEqual(validate({...draft,type:'delay',delay:'1'}).payload, {type:'delay',milliseconds:1})
  assert.equal(validate({...draft, values: Array(1000).fill('-1000000').join(',')}).payload.type, 'sum')
})
test('rejects malformed integers, excessive sums, delays, timeouts and budgets', () => {
  for (const values of ['', '1,,2', '1.2', '1e5', '1000001', '-1000001', Array(1001).fill(0).join(',')])
    assert.throws(() => validate({...draft,values}))
  for (const value of ['0','-1','60001','2.5','']) {
    assert.throws(() => validate({...draft,type:'delay',delay:value}))
    assert.throws(() => validate({...draft,timeout:value}))
  }
  for (const budget of ['0','11','abc']) assert.throws(() => validate({...draft,budget}))
})
test('distinguishes HTTP failures and ambiguous network errors', async t => {
  t.mock.method(globalThis, 'fetch', async () => Response.json({error:'task storage unavailable'}, {status:503}))
  await assert.rejects(api.tasks(new AbortController().signal), e => describeError(e) === 'Task storage unavailable (503)')
  assert.match(describeError(new HttpError(503, 'task store full')), /store full/)
  assert.match(describeError(new TypeError()), /unreachable/)
})

class Tab extends EventTarget {
  hidden = false
  set(hidden: boolean) { this.hidden = hidden; this.dispatchEvent(new Event('visibilitychange')) }
}

test('polling waits for completion, cancels on hide and resumes immediately', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const signals: AbortSignal[] = []
  const tab = new Tab()
  const loop = poll(signal => new Promise<void>(resolve => {
    signals.push(signal)
    signal.addEventListener('abort', () => resolve())
  }), assert.fail, tab)
  t.mock.timers.tick(5000)
  await loop.refresh()
  assert.equal(signals.length, 1)
  tab.set(true)
  await Promise.resolve()
  assert.ok(signals[0].aborted)
  t.mock.timers.tick(30000)
  assert.equal(signals.length, 1)
  tab.set(false)
  assert.equal(signals.length, 2)
  loop.stop()
  assert.ok(signals[1].aborted)
})

test('failure doubles the delay; success restores one-second cadence', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  let calls = 0, errors = 0
  const loop = poll(async () => { if (++calls < 3) throw Error('offline') }, () => errors++, new Tab())
  for (const wait of [2000,4000,1000]) {
    await Promise.resolve()
    const before = calls
    t.mock.timers.tick(wait - 1)
    assert.equal(calls, before)
    t.mock.timers.tick(1)
    assert.equal(calls, before + 1)
  }
  loop.stop()
  assert.equal(errors, 2)
})
