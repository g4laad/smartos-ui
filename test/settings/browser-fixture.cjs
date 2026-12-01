#!/usr/bin/env node
'use strict'

const fs = require('node:fs')
const path = require('node:path')
const { execFileSync } = require('node:child_process')

process.umask(0o077)
const root = execFileSync(process.execPath, [path.join(__dirname, '../browser-fixture.cjs')], { encoding: 'utf8' }).trim()
try {
  const uuid = '00000000-0000-0000-0000-000000000501'
  fs.writeFileSync(path.join(root, 'data/db/vm', `${uuid}.json`), JSON.stringify({
    v: 1,
    uuid,
    brand: 'lx',
    alias: 'settings-browser-owned',
    state: 'running',
    hvm: false,
    autoboot: true,
    firewall_enabled: false,
    quota: 12,
    max_physical_memory: 256,
    max_locked_memory: 128,
    max_swap: 512,
    cpu_cap: 317,
    cpu_shares: 113,
    kernel_version: '6.1',
    billing_id: '00000000-0000-0000-0000-000000000000',
    owner_uuid: '00000000-0000-0000-0000-000000000000',
    image_uuid: '00000000-0000-0000-0000-000000000101',
    limit_priv: 'default',
    zfs_filesystem: `zones/${uuid}`,
    zonepath: `/zones/${uuid}`,
    nics: [],
    create_timestamp: '2026-12-01T00:00:00Z',
    last_modified: '2026-12-01T00:00:00Z',
    platform_buildstamp: 'settings-fixture',
    customer_metadata: { root_pw: 'SETTINGS_FIXTURE_SECRET_MUST_NOT_ROUNDTRIP' },
    internal_metadata: { password: 'SETTINGS_FIXTURE_INTERNAL_SECRET' }
  }))
  const osVM = JSON.parse(fs.readFileSync(path.join(root, 'data/db/vm', `${uuid}.json`), 'utf8'))
  for (const [suffix, brand] of [['502', 'bhyve'], ['503', 'kvm']]) {
    const id = `00000000-0000-0000-0000-000000000${suffix}`
    fs.writeFileSync(path.join(root, 'data/db/vm', `${id}.json`), JSON.stringify({
      ...osVM,
      uuid: id,
      brand,
      alias: `settings-${brand}-owned`,
      state: 'stopped',
      hvm: true,
      ram: 512,
      vcpus: 1,
      disks: [],
      com1: '/dev/zconsole',
      com2: 'socket,/tmp/vm.ttyb',
      zlog_mode: 'g--',
      zlog_name: 'platform.log',
      image_uuid: '00000000-0000-0000-0000-000000000102',
      zfs_filesystem: `zones/${id}`,
      zonepath: `/zones/${id}`
    }))
  }
  // Use one database for the native settings fixture and the real vminfod mock.
  fs.symlinkSync(path.join(root, 'data/db/vm'), path.join(root, 'vm'), 'dir')
  fs.copyFileSync(path.join(__dirname, 'vmadm.cjs'), path.join(root, 'mock/vmadm.settings'))
  fs.chmodSync(path.join(root, 'mock/vmadm.settings'), 0o700)
  fs.renameSync(path.join(root, 'mock/vmadm'), path.join(root, 'mock/vmadm.before-settings'))
  fs.writeFileSync(path.join(root, 'mock/vmadm'), `#!/bin/bash
here=$(cd "$(dirname "$0")" && pwd) || exit 1
case "$1" in
  get|update) exec "$here/vmadm.settings" "$@" ;;
  validate) if [[ "$2" == update ]]; then exec "$here/vmadm.settings" "$@"; fi ;;
esac
exec "$here/vmadm.before-settings" "$@"
`, { mode: 0o700 })
  process.stdout.write(`${root}\n`)
} catch (error) {
  fs.rmSync(root, { recursive: true, force: true })
  throw error
}
