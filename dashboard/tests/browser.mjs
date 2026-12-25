// Use a dedicated local coordinator, with no external workers or queued jobs.
import { chromium } from 'playwright-core'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdir } from 'node:fs/promises'
import assert from 'node:assert/strict'

const port = Number(process.env.REDRUST_PORT ?? 8080)
assert.ok(Number.isInteger(port) && port > 0 && port <= 65535)
const base = `http://127.0.0.1:${port}`
const tasks = await (await fetch(`${base}/tasks`)).json()
assert.ok(tasks.every(t => t.result), 'Use a dedicated namespace with no unfinished tasks')
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN })
const page = await browser.newPage({ viewport: {width:1440,height:960}, reducedMotion:'reduce' })
page.setDefaultTimeout(16000)
const errors = []
page.on('pageerror', e => errors.push(e.message))
const children = []
function worker(name) {
  const child = spawn('../target/debug/network-worker', ['--coordinator',base,'--worker-id',name], {stdio:'inherit'})
  children.push(child)
  return child
}
async function stop(child, signal = 'SIGINT') {
  if (child.exitCode !== null || child.signalCode !== null) return
  const exit = once(child,'exit')
  child.kill(signal)
  await exit
}
const button = name => page.getByRole('button',{name, exact:true})
const dialog = page.getByRole('dialog')
async function submit(delay, timeout) {
  await button('New task').click()
  if (delay) {
    await button('Delay').click()
    await dialog.getByLabel('Delay (ms)').fill(String(delay))
  } else {
    await dialog.locator('textarea').fill('12, -2, 32')
  }
  await dialog.getByLabel('Timeout (ms)').fill(String(timeout))
  const response = page.waitForResponse(r => r.url() === `${base}/tasks` && r.request().method() === 'POST')
  await button('Submit task').click()
  const result = await response
  assert.equal(result.status(),201)
  const task = await result.json()
  await dialog.waitFor({state:'hidden'})
  await button('Dismiss').click()
  return task.id
}
async function open(id) {
  await page.getByRole('link',{name:'Tasks',exact:true}).click()
  await page.getByLabel('Search tasks').fill(id)
  await button(`Open task ${id}`).click()
}
async function check(id, status, attempts, result) {
  await open(id)
  await dialog.getByText(status,{exact:true}).waitFor()
  await dialog.getByText(`${attempts} / 2`, {exact:true}).waitFor()
  assert.equal(await dialog.locator('dd').last().innerText(), result)
  console.log(id, status, attempts, result)
  await page.keyboard.press('Escape')
}
async function screenshot(name, width, height) {
  await page.setViewportSize({width,height})
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} overflow`)
  await page.screenshot({path:`screenshots/${name}.png`,fullPage:true})
}
try {
  await mkdir('screenshots',{recursive:true})
  await page.goto(base)
  await page.getByText('Live',{exact:true}).waitFor()
  const alpha = worker('alpha')
  const interrupted = await submit(2500,3200)
  await open(interrupted)
  await dialog.getByText('alpha',{exact:true}).waitFor()
  await dialog.getByText('Running',{exact:true}).waitFor()
  await stop(alpha,'SIGKILL')
  await dialog.getByText('Lease expired',{exact:true}).waitFor()
  await dialog.getByText('Pending',{exact:true}).waitFor()
  worker('beta')
  await dialog.getByText('beta',{exact:true}).waitFor()
  await dialog.getByText('2 / 2',{exact:true}).waitFor()
  await dialog.getByText('Succeeded',{exact:true}).waitFor()
  await screenshot('recovery',1440,960)
  await page.keyboard.press('Escape')
  console.log('UI recovery: alpha killed → Lease expired → Pending → beta Succeeded on attempt 2')
  worker('alpha')
  const delay = await submit(1800,3000)
  const sum = await submit(null,1000)
  const timeout = await submit(1000,100)
  await check(sum,'Succeeded',1,'Sum: 42')
  await check(delay,'Succeeded',1,'Delay: 1800 ms')
  await check(timeout,'Failed',2,'Timed out')
  await page.getByRole('link',{name:'Overview',exact:true}).click()
  await submit(6500,8000)
  await submit(6500,8000)
  await submit(null,1000)
  await page.locator('.metric.Running strong').filter({hasText:/^2$/}).waitFor()
  await page.locator('.metric.Pending strong').filter({hasText:/^1$/}).waitFor()
  await screenshot('overview',1440,960)
  await screenshot('mobile',390,844)
  await page.getByRole('link',{name:'Workers',exact:true}).click()
  await page.locator('summary').filter({hasText:'alpha'}).click()
  await screenshot('workers-mobile',390,844)
  await page.getByRole('link',{name:'Tasks',exact:true}).click()
  await page.getByLabel('Filter status').selectOption('Failed')
  await button(`Open task ${timeout}`).waitFor()
  await screenshot('tasks-mobile',320,720)
  await page.context().setOffline(true)
  await page.getByText('Stale',{exact:true}).waitFor()
  await button(`Open task ${timeout}`).waitFor()
  await page.context().setOffline(false)
  await button('Refresh now').click()
  await page.getByText('Live',{exact:true}).waitFor()
  await page.getByRole('link',{name:'Overview',exact:true}).click()
  await page.locator('.metric.Pending strong').filter({hasText:/^0$/}).waitFor()
  assert.deepEqual(errors,[])
  console.log('Desktop, mobile, filters, stale snapshot and reconnection passed')
} finally {
  await browser.close()
  await Promise.all(children.map(c => stop(c)))
}
