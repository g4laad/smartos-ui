const assert = require('node:assert/strict')
const { execFile } = require('node:child_process')
const { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } = require('node:fs/promises')
const { tmpdir } = require('node:os')
const { join } = require('node:path')
const { promisify } = require('node:util')
const { test } = require('node:test')

const runFile = promisify(execFile)

async function fixture (t) {
  const root = await mkdtemp(join(tmpdir(), 'smartos-ui-vmadm-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  await Promise.all([
    mkdir(join(root, 'mock')),
    mkdir(join(root, 'data/db/vm'), { recursive: true }),
    mkdir(join(root, 'data/db/img'), { recursive: true })
  ])
  const script = join(root, 'mock/vmadm')
  await copyFile(join(__dirname, 'mock/vmadm'), script)
  return {
    root,
    run: (...args) => runFile(script, args, { timeout: 10000 }),
    create: async (payload) => {
      const input = join(root, 'payload.json')
      await writeFile(input, JSON.stringify(payload))
      // The mock opens /dev/stdin, which requires a real file or pipe rather
      // than Node's Unix-domain socket used by execFile's default stdin.
      return runFile('/bin/sh', ['-c', '"$1" create < "$2"', 'vmadm-test', script, input], { timeout: 10000 })
    }
  }
}

for (const [name, properties, expected] of [
  ['omitted booleans receive defaults', {}, { autoboot: true, firewall_enabled: false }],
  ['explicit true booleans survive create', { autoboot: true, firewall_enabled: true }, { autoboot: true, firewall_enabled: true }],
  ['explicit false booleans survive create', { autoboot: false, firewall_enabled: false }, { autoboot: false, firewall_enabled: false }]
]) {
  test(name, async (t) => {
    const f = await fixture(t)
    const uuid = '00000000-0000-0000-0000-000000000001'
    await f.create({ uuid, brand: 'joyent', ...properties })
    const vm = JSON.parse(await readFile(join(f.root, 'data/db/vm', `${uuid}.json`), 'utf8'))
    assert.equal(vm.autoboot, expected.autoboot)
    assert.equal(vm.firewall_enabled, expected.firewall_enabled)
  })
}

for (const brand of ['bhyve', 'kvm', 'joyent', 'joyent-minimal', 'lx', 'builder', 'other']) {
  test(`info ${brand}`, async (t) => {
    const f = await fixture(t)
    const uuid = '00000000-0000-0000-0000-000000000002'
    await writeFile(join(f.root, 'data/db/vm', `${uuid}.json`), JSON.stringify({ uuid, brand }))
    if (brand === 'bhyve' || brand === 'kvm') {
      const result = await f.run('info', uuid)
      const { vnc } = JSON.parse(result.stdout)
      assert.equal(vnc.host, '127.0.0.1')
      assert.equal(Number.isInteger(vnc.port), true)
      assert.equal(Number.isInteger(vnc.display), true)
      assert.equal(result.stderr, '')
    } else {
      await assert.rejects(f.run('info', uuid), (error) => {
        assert.equal(error.code, 1)
        assert.equal(error.stdout, '')
        assert.equal(error.stderr.trim(), `Unable to get VM info for VM ${uuid}: no info types supported for brand ${brand}`)
        return true
      })
    }
  })
}

test('imgadm executable lists isolated fixture images through its shebang', async (t) => {
  const f = await fixture(t)
  const script = join(f.root, 'mock/imgadm')
  await copyFile(join(__dirname, 'mock/imgadm'), script)
  const image = { manifest: { uuid: '00000000-0000-0000-0000-000000000101', name: 'fixture' } }
  await writeFile(join(f.root, 'data/db/img/fixture.json'), JSON.stringify(image))
  const result = await runFile(script, ['list', '-j'], { timeout: 10000 })
  assert.deepEqual(JSON.parse(result.stdout), [image])
})

test('reboot preserves running VM configuration and rejects stopped VMs', async (t) => {
  const f = await fixture(t)
  const uuid = '00000000-0000-0000-0000-000000000003'
  const path = join(f.root, 'data/db/vm', `${uuid}.json`)
  await writeFile(path, JSON.stringify({ uuid, brand: 'joyent', state: 'running', alias: 'keep', boot_timestamp: 'old' }))
  await f.run('reboot', uuid)
  const vm = JSON.parse((await f.run('get', uuid)).stdout)
  assert.equal(vm.alias, 'keep')
  assert.equal(vm.state, 'running')
  assert.notEqual(vm.boot_timestamp, 'old')
  vm.state = 'stopped'
  await writeFile(path, JSON.stringify(vm))
  await assert.rejects(f.run('reboot', uuid), /not running/)
  assert.deepEqual(JSON.parse(await readFile(path, 'utf8')), vm)
})

test('storage lookup returns actual dataset paths without guest metadata', async (t) => {
  const f = await fixture(t)
  const uuid = '00000000-0000-0000-0000-000000000004'
  const storage = {
    uuid,
    alias: 'unusual-layout',
    zfs_filesystem: 'tank/custom-root',
    disks: [{ path: '/dev/zvol/rdsk/archive/external-disk' }],
    datasets: ['archive/delegated']
  }
  await writeFile(join(f.root, 'data/db/vm', `${uuid}.json`), JSON.stringify({
    ...storage, customer_metadata: { password: 'must-not-leak' }, internal_metadata: { secret: true }
  }))
  const result = await f.run('lookup', '-j', '-o', 'uuid,alias,zfs_filesystem,zonepath,datasets,disks,filesystems')
  assert.deepEqual(JSON.parse(result.stdout), [storage])
  await assert.rejects(f.run('lookup', '-j', '-o', 'customer_metadata'), /fixed storage lookup/)
})
