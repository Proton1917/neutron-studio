const assert = require('node:assert/strict')
const { randomUUID } = require('node:crypto')
const { EventEmitter, on } = require('node:events')
const { test } = require('node:test')

const { buildPythonScheduler } = require('./build.cjs')

const { PythonScheduler } = require(buildPythonScheduler())

function openScheduler(t) {
  const events = new EventEmitter()
  const changes = on(events, 'change')
  const scheduler = new PythonScheduler((batch) => {
    for (const change of batch) events.emit('change', change)
  })
  const timer = setTimeout(() => events.emit('error', new Error('Scheduler stalled')), 5000)
  t.after(() => {
    clearTimeout(timer)
    scheduler.close()
    return changes.return()
  })
  const next = async () => (await changes.next()).value[0]
  return { scheduler, next }
}

void test('a queued deadline leaves the running script intact and a late reply cannot finish its successor', async (t) => {
  const { scheduler, next } = openScheduler(t)
  const running = randomUUID()
  const waiting = randomUUID()
  const following = randomUUID()
  scheduler.submit(running, 120_000)
  scheduler.submit(waiting, 100)
  scheduler.submit(following, 60_000)
  assert.deepEqual(await next(), { id: running, kind: 'start', interrupt: false })
  assert.deepEqual(await next(), { id: waiting, kind: 'timeout', interrupt: false })
  scheduler.cancel(running)
  assert.deepEqual(await next(), { id: running, kind: 'cancelled', interrupt: true })
  assert.deepEqual(await next(), { id: following, kind: 'start', interrupt: false })
  scheduler.finish(running)
  scheduler.finish(following)
  assert.deepEqual(await next(), { id: following, kind: 'finished', interrupt: false })
})

void test('a running timeout stops the worker before dispatching the next uncancelled script', async (t) => {
  const { scheduler, next } = openScheduler(t)
  const running = randomUUID()
  const skipped = randomUUID()
  const following = randomUUID()
  scheduler.submit(running, 250)
  scheduler.submit(skipped, 60_000)
  scheduler.submit(following, 60_000)
  scheduler.cancel(skipped)
  assert.deepEqual(await next(), { id: running, kind: 'start', interrupt: false })
  assert.deepEqual(await next(), { id: skipped, kind: 'cancelled', interrupt: false })
  assert.deepEqual(await next(), { id: running, kind: 'timeout', interrupt: true })
  assert.deepEqual(await next(), { id: following, kind: 'start', interrupt: false })
})
