'use strict'

const assert = require('node:assert/strict')
const { execFile } = require('node:child_process')
const { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } = require('node:fs/promises')
const { tmpdir } = require('node:os')
const { join } = require('node:path')
const { promisify } = require('node:util')
const { test } = require('node:test')

const runFile = promisify(execFile)
const ID = '00000000-0000-0000-0000-000000000501'

async function fixture (t, brand = 'lx') {
  const root = await mkdtemp(join(tmpdir(), 'smartos-ui-settings-mock-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  await mkdir(join(root, 'mock'))
  await mkdir(join(root, 'data/db/vm'), { recursive: true })
  const script = join(root, 'mock/vmadm')
  await copyFile(join(__dirname, '../mock/vmadm'), script)
  const vm = {
    uuid: ID,
    brand,
    state: 'running',
    alias: 'original',
    autoboot: true,
    cpu_cap: 317,
    cpu_shares: 113,
    customer_metadata: { root_pw: 'preserved-secret' },
    nics: [{ ip: '192.0.2.17' }],
    last_modified: '2026-01-01T00:00:00Z'
  }
  const file = join(root, 'data/db/vm', `${ID}.json`)
  await writeFile(file, JSON.stringify(vm))
  return {
    vm,
    read: async () => JSON.parse(await readFile(file, 'utf8')),
    get: async () => JSON.parse((await runFile(script, ['get', ID], { timeout: 2000 })).stdout),
    command: async (args, payload) => {
      const input = join(root, 'payload.json')
      await writeFile(input, JSON.stringify(payload))
      // /dev/stdin needs a real file/pipe, not execFile's Unix-domain socket.
      return runFile('/bin/sh', ['-c', 'input=$1; shift; exec "$@" < "$input"', 'settings-test', input, script, ...args], { timeout: 2000 })
    }
  }
}

for (const brand of ['joyent', 'joyent-minimal', 'builder', 'lx', 'bhyve', 'kvm']) {
  test(`native settings mock validates actual ${brand} brand without mutating`, async t => {
    const fixtureVM = await fixture(t, brand)
    const result = await fixtureVM.command(['validate', 'update', brand], { alias: 'preview', autoboot: false })
    assert.match(result.stderr, new RegExp(`VALID 'update' payload for ${brand}`))
    assert.deepEqual(await fixtureVM.read(), fixtureVM.vm)
  })
}

test('native settings mock updates only supplied alias/autoboot and preserves other configuration', async t => {
  const f = await fixture(t)
  await f.command(['update', ID], { alias: 'renamed', autoboot: false })
  const observed = await f.get()
  assert.deepEqual(observed, { ...f.vm, alias: 'renamed', autoboot: false, last_modified: observed.last_modified })
  assert.notEqual(observed.last_modified, f.vm.last_modified)
  await f.command(['update', ID], { alias: 'alias-only' })
  assert.equal((await f.get()).autoboot, false)
})

for (const [name, payload] of [
  ['arbitrary native metadata', { customer_metadata: { root_pw: 'overwrite' } }],
  ['wrong boolean type', { autoboot: 'false' }],
  ['wrong alias type', { alias: 12 }],
  ['negative CPU cap', { cpu_cap: -1 }],
  ['fractional CPU cap', { cpu_cap: 0.5 }],
  ['string CPU cap', { cpu_cap: '100' }],
  ['negative CPU shares', { cpu_shares: -1 }],
  ['fractional CPU shares', { cpu_shares: 0.5 }],
  ['boolean CPU shares', { cpu_shares: true }],
  ['non-object payload', []]
]) {
  test(`native settings mock rejects ${name} without changing VM`, async t => {
    const f = await fixture(t)
    await assert.rejects(f.command(['validate', 'update', 'lx'], payload))
    await assert.rejects(f.command(['update', ID], payload))
    assert.deepEqual(await f.read(), f.vm)
  })
}

test('native settings mock requires the separate actual-brand validation argument', async t => {
  const f = await fixture(t)
  await assert.rejects(f.command(['validate', 'update'], { alias: 'new' }), /Unsupported settings brand/)
  await assert.rejects(f.command(['validate', 'update', 'unknown'], { alias: 'new' }), /Unsupported settings brand/)
  assert.deepEqual(await f.read(), f.vm)
})

test('native mock preserves explicit zero cap and relative shares without changing other fields', async t => {
  const f = await fixture(t)
  await f.command(['validate', 'update', 'lx'], { cpu_cap: 0, cpu_shares: 0 })
  await f.command(['update', ID], { cpu_cap: 0, cpu_shares: 0 })
  const observed = await f.get()
  assert.equal(observed.cpu_cap, 0)
  assert.equal(observed.cpu_shares, 0)
  assert.deepEqual(observed.customer_metadata, f.vm.customer_metadata)
})

test('OS memory updates preserve omitted limits and HVM rejects OS fields', async t => {
  const f = await fixture(t)
  await f.command(['validate', 'update', 'lx'], { max_physical_memory: 512, quota: 20 })
  await f.command(['update', ID], { max_physical_memory: 512, quota: 20 })
  const vm = await f.get()
  assert.equal(vm.max_physical_memory, 512)
  assert.equal(vm.quota, 20)
  assert.equal(vm.cpu_cap, f.vm.cpu_cap)
  await assert.rejects(f.command(['validate', 'update', 'bhyve'], { quota: 20 }))
  await assert.rejects(f.command(['validate', 'update', 'lx'], { max_swap: 1.5 }))
})

test('HVM resources validate for bhyve/KVM and do not accept OS brands or fractional CPUs', async t => {
  for (const brand of ['bhyve', 'kvm']) {
    const f = await fixture(t, brand)
    await f.command(['validate', 'update', brand], { ram: 1024, vcpus: 2 })
    await f.command(['update', ID], { ram: 1024, vcpus: 2 })
    assert.equal((await f.get()).ram, 1024)
    assert.equal((await f.get()).vcpus, 2)
    await assert.rejects(f.command(['validate', 'update', brand], { vcpus: 1.5 }))
  }
  const f = await fixture(t)
  await assert.rejects(f.command(['validate', 'update', 'lx'], { ram: 1024 }))
})
