'use strict'
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { mkdtempSync, writeFileSync, readFileSync, existsSync, rmSync, mkdirSync } = require('node:fs')
const { tmpdir } = require('node:os')
const { join, resolve } = require('node:path')
const { spawnSync } = require('node:child_process')

const launcher = resolve('tools/ui.sh')
const installer = resolve('tools/ui-manta-installer.sh')
function fixture (t) {
  const root = mkdtempSync(join(tmpdir(), 'ui-wrappers-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  mkdirSync(join(root, 'bin'))
  return root
}
function runLauncher (mode) {
  return spawnSync('bash', ['-c', `
    mkdir() { [[ "$MODE" != mkdir ]]; }
    exec() { printf '%s|%s|%s' "$UI_BIND_HTTP_ADDRESS" "$UI_BIND_HTTPS_ADDRESS" "$*"; }
    export -f mkdir exec
    bash "$LAUNCHER"
  `], { encoding: 'utf8', env: { ...process.env, LAUNCHER: launcher, MODE: mode, Admin_IP: '192.0.2.10', UI_BIND_HTTP_ADDRESS: '0.0.0.0:8880', UI_BIND_HTTPS_ADDRESS: '0.0.0.0:4443' } })
}
test('UI launcher rejects chroot directory failure', () => {
  const result = runLauncher('mkdir')
  assert.notEqual(result.status, 0, result.stderr)
  assert.equal(result.stdout, '')
})
test('UI launcher binds both listeners to loopback despite public address environment settings', () => {
  const result = runLauncher('ok')
  assert.equal(result.status, 0, result.stderr)
  assert.equal(result.stdout, '127.0.0.1:8880|127.0.0.1:4443|./bin/ui')
})
function bootstrap (t, args = [], overrides = {}) {
  const root = fixture(t)
  const log = join(root, 'curl.log')
  const temporary = join(root, 'installer')
  writeFileSync(join(root, 'bin', 'curl'), `#!/bin/bash
printf '%s\\n' "$*" >> "$CURL_LOG"
[[ "$CURL_FAIL" != 1 ]] || exit 22
out=
while (( $# )); do
  if [[ "$1" == -o ]]; then out=$2; shift 2; else shift; fi
done
if [[ -z "$out" ]]; then
  printf '%s\\n' "$LATEST"
else
  printf '#!/bin/bash\\nprintf "%%s\\n" "$*" > "$CHILD_ARGS"\\nexit %s\\n' "$CHILD_STATUS" > "$out"
fi
`, { mode: 0o755 })
  writeFileSync(join(root, 'bin', 'mktemp'), '#!/bin/bash\n: > "$TEMPORARY"\nprintf "%s\\n" "$TEMPORARY"\n', { mode: 0o755 })
  const env = { ...process.env, PATH: `${join(root, 'bin')}:${process.env.PATH}`, CURL_LOG: log, TEMPORARY: temporary, CHILD_ARGS: join(root, 'child.args'), CHILD_STATUS: '0', LATEST: '/Joyent_Dev/public/builds/smartos-ui/master-fixture', ...overrides }
  const result = spawnSync('bash', [installer, ...args], { encoding: 'utf8', env })
  return { root, log, temporary, result }
}
test('bootstrap dry run resolves once without creating a temporary installer', t => {
  const f = bootstrap(t, ['-n'])
  assert.equal(f.result.status, 0, f.result.stderr)
  assert.equal(f.result.stdout.trim(), 'https://us-central.manta.mnx.io/Joyent_Dev/public/builds/smartos-ui/master-fixture/smartos-ui/uiadm.sh')
  assert.equal(existsSync(f.temporary), false)
  assert.equal(readFileSync(f.log, 'utf8').trim().split('\n').length, 1)
})
test('bootstrap uses resolved version, verified HTTPS and preserves child status while cleaning up', t => {
  const f = bootstrap(t, ['-b', 'release'], { CHILD_STATUS: '17' })
  assert.equal(f.result.status, 17, f.result.stderr)
  assert.equal(readFileSync(join(f.root, 'child.args'), 'utf8').trim(), 'install -b release master-fixture')
  assert.equal(existsSync(f.temporary), false)
  const calls = readFileSync(f.log, 'utf8').trim().split('\n')
  assert.equal(calls.length, 2)
  for (const call of calls) {
    assert.match(call, /--fail --show-error --silent --location --proto =https --proto-redir =https/)
    assert.doesNotMatch(call, /--insecure|(?:^| )-k(?: |$)/)
  }
})
test('bootstrap download failure is nonzero and cleans its temporary file', t => {
  const f = bootstrap(t, [], { CURL_FAIL: '1' })
  assert.notEqual(f.result.status, 0)
  assert.equal(existsSync(f.temporary), false)
})
for (const branch of ['', '../bad', 'bad/name', 'bad name', 'bad\nname']) {
  test(`bootstrap rejects invalid branch ${JSON.stringify(branch)} before downloading`, t => {
    const f = bootstrap(t, ['-b', branch])
    assert.notEqual(f.result.status, 0)
    assert.equal(existsSync(f.log), false)
  })
}
for (const latest of ['', '/releases/..', '/releases/bad name']) {
  test(`bootstrap rejects invalid resolved release ${JSON.stringify(latest)}`, t => {
    const f = bootstrap(t, [], { LATEST: latest })
    assert.notEqual(f.result.status, 0)
    assert.equal(existsSync(f.temporary), false)
  })
}
