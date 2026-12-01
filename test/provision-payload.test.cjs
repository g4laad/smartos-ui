'use strict'
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const { mkdtempSync, rmSync } = require('node:fs')
const { tmpdir } = require('node:os')
const { join, resolve } = require('node:path')
const { spawnSync } = require('node:child_process')

const temporary = mkdtempSync(join(tmpdir(), 'provision-merge-'))
after(() => rmSync(temporary, { recursive: true, force: true }))
const bundle = join(temporary, 'merge.cjs')
const build = spawnSync(resolve('ui/assets/node_modules/.bin/esbuild'), [resolve('ui/assets/provision-payload.js'), '--bundle', '--platform=node', '--format=cjs', `--outfile=${bundle}`], { encoding: 'utf8' })
assert.equal(build.status, 0, build.stderr)
const { mergeProperties } = require(bundle)

const guided = {
  alias: 'guided', ram: 1024, nics: [{ nic_tag: 'admin' }],
  customer_metadata: { collision: 'guided', ssh: 'ssh-rsa fixture', nested: { guided: true } },
  internal_metadata: { collision: 'guided', root_pw: 'fixture-password', 'operator-script': '#!/bin/sh\necho fixture' }
}
const additional = {
  alias: 'additional', quota: 20, nics: [{ nic_tag: 'external' }],
  customer_metadata: { collision: 'additional', cloud: 'config', nested: { additional: true } },
  internal_metadata: { collision: 'additional', custom: 'retained' }
}

test('extend preserves noncolliding metadata and gives guided properties precedence without recursive merge', () => {
  assert.deepEqual(mergeProperties(guided, additional, 'extend'), {
    alias: 'guided', ram: 1024, quota: 20, nics: [{ nic_tag: 'admin' }],
    customer_metadata: { collision: 'guided', ssh: 'ssh-rsa fixture', cloud: 'config', nested: { guided: true } },
    internal_metadata: { collision: 'guided', root_pw: 'fixture-password', 'operator-script': '#!/bin/sh\necho fixture', custom: 'retained' }
  })
})
test('replace gives additional properties precedence and still retains guided-only metadata', () => {
  assert.deepEqual(mergeProperties(guided, additional, 'replace'), {
    alias: 'additional', ram: 1024, quota: 20, nics: [{ nic_tag: 'external' }],
    customer_metadata: { collision: 'additional', ssh: 'ssh-rsa fixture', cloud: 'config', nested: { additional: true } },
    internal_metadata: { collision: 'additional', root_pw: 'fixture-password', 'operator-script': '#!/bin/sh\necho fixture', custom: 'retained' }
  })
})
test('ignore uses only additional properties', () => {
  assert.deepEqual(mergeProperties(guided, additional, 'ignore'), additional)
})
test('additional null arrays and scalars are rejected for every strategy', () => {
  for (const strategy of ['extend', 'replace', 'ignore']) {
    for (const value of [null, [], ['not-an-object'], 'text', 1, true]) {
      assert.throws(() => mergeProperties(guided, value, strategy), /JSON object/)
    }
  }
})
test('metadata key merges reject nonobjects instead of silently losing properties', () => {
  for (const key of ['customer_metadata', 'internal_metadata']) {
    for (const strategy of ['extend', 'replace']) {
      for (const invalid of [null, [], 'invalid', 10]) {
        assert.throws(() => mergeProperties({ [key]: invalid }, { [key]: { retained: true } }, strategy), /merging metadata/)
        assert.throws(() => mergeProperties({ [key]: { retained: true } }, { [key]: invalid }, strategy), /merging metadata/)
      }
    }
  }
})
test('nonmerged values retain shallow semantics and inputs are unchanged', () => {
  const beforeGuided = JSON.stringify(guided)
  const beforeAdditional = JSON.stringify(additional)
  mergeProperties(guided, additional, 'extend')
  mergeProperties(guided, additional, 'replace')
  assert.equal(JSON.stringify(guided), beforeGuided)
  assert.equal(JSON.stringify(additional), beforeAdditional)
  assert.deepEqual(mergeProperties({}, { internal_metadata: 'vmadm-validates' }, 'extend'), { internal_metadata: 'vmadm-validates' })
  assert.deepEqual(mergeProperties(guided, { internal_metadata: null }, 'ignore'), { internal_metadata: null })
})
