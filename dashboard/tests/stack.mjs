// Run only on the dedicated demo stack: interrupts one worker and restarts services.
import assert from 'node:assert/strict'
import {execFileSync} from 'node:child_process'
import {chromium} from 'playwright-core'
import {mkdir} from 'node:fs/promises'
import {setTimeout as delay} from 'node:timers/promises'

const base = 'http://127.0.0.1:18080'
const podman = (...args) => execFileSync('podman', args, {encoding:'utf8'}).trim()
const services = ['alpha','beta','coordinator','redis']
for (const role of services) {
  assert.equal(podman('inspect','--format','{{index .Config.Labels "io.redrust.stack"}}',`redrust-v1-${role}`),'v1')
  assert.equal(podman('port',`redrust-v1-${role}`),role === 'coordinator' ? '8080/tcp -> 127.0.0.1:18080' : '')
}
async function get(path) {
  const response = await fetch(base+path,{signal:AbortSignal.timeout(3000)})
  if (!response.ok) throw new Error(`HTTP ${response.status}`)
  return response.json()
}
async function until(read, matches) {
  const end = Date.now()+30000
  let last
  do {
    try {
      last = await read()
      if (matches(last)) return last
    } catch (error) {last = error.message}
    await delay(200)
  } while (Date.now()<end)
  throw new Error(`Timed out: ${JSON.stringify(last)}`)
}
assert.ok((await get('/tasks')).every(t => t.result),'Use an idle dedicated stack')
const browser = await chromium.launch({executablePath:process.env.CHROME_BIN})
const page = await browser.newPage()
const button = name => page.getByRole('button',{name,exact:true})
async function submit(delay) {
  await button('New task').click()
  await button('Delay').click()
  await page.getByLabel('Delay (ms)').fill(String(delay))
  await page.getByLabel('Timeout (ms)').fill('8500')
  const done = page.waitForResponse(r => r.url() === base+'/tasks' && r.request().method() === 'POST')
  await button('Submit task').click()
  const response = await done
  assert.equal(response.status(),201)
  await button('Dismiss').click()
  return (await response.json()).id
}
let stopped
try {
  await page.goto(base+'/#/workers')
  await page.locator('summary .recent').nth(1).waitFor()
  const ids = [await submit(6500),await submit(6500)]
  const read = () => Promise.all(ids.map(id => get('/tasks/'+id)))
  const running = await until(read, tasks => tasks.every(t=>t.status==='Running'))
  assert.deepEqual(running.map(t=>t.worker_id).sort(),['alpha','beta'])
  const first = await get('/workers')
  assert.equal(first.length,2)
  await until(()=>get('/workers'), workers =>
    first.every(p => workers.some(w => w.worker_id===p.worker_id && w.last_seen_ms>p.last_seen_ms)))
  assert.deepEqual(await read(),running)
  console.log('Both workers pulsed during Delay; leases and attempts unchanged')
  stopped = 'redrust-v1-'+running[0].worker_id
  podman('kill',stopped)
  podman('restart','redrust-v1-coordinator')
  await until(()=>get('/workers'), workers => workers.length===1 && workers[0].worker_id===running[1].worker_id)
  const finished = await until(read, tasks => tasks.every(t=>t.status==='Succeeded'))
  assert.equal(await page.locator('summary .recent').count(),1)
  assert.deepEqual(finished.map(t=>t.attempts),[2,1])
  assert.equal(finished[0].last_failure,'lease_expired')
  assert.equal(finished[0].worker_id,running[1].worker_id)
  console.log('Recovered after worker kill and coordinator restart:',finished[0].id,finished[0].worker_id)
  podman('start',stopped)
  stopped = undefined
  await page.locator('summary .recent').nth(1).waitFor()
  podman('restart','redrust-v1-redis')
  await until(()=>get('/health'), health => health.ready)
  assert.deepEqual(await read(),finished)
  await mkdir('screenshots',{recursive:true})
  await page.screenshot({path:'screenshots/stack.png',fullPage:true})
  console.log('Both workers registered; identical task records after Redis restart; only loopback UI/API published')
} finally {
  if (stopped) podman('start',stopped)
  await browser.close()
}
