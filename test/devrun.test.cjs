const assert = require('node:assert/strict')
const { spawn, execFileSync } = require('node:child_process')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { test } = require('node:test')

const launcherSource = path.join(__dirname, '..', 'tools', 'devrun.sh')
const realTail = execFileSync('sh', ['-c', 'command -v tail'], { encoding: 'utf8' }).trim()
const common = `const fs = require('node:fs');
const path = require('node:path');
function record(name, fields = {}) {
  fs.appendFileSync(process.env.SUPERVISOR_RECORD, JSON.stringify({ name, pid: process.pid, ...fields }) + '\\n');
}
`

function executable (file, source) {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, source, { mode: 0o755 })
}

function fixture (t, mode, supplied = false) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'devrun-supervisor-'))
  const root = path.join(base, 'checkout with spaces')
  const fixtures = supplied ? path.join(base, 'operator fixtures') : path.join(root, 'test')
  const bin = path.join(base, 'bin')
  const temporary = path.join(base, 'temporary')
  fs.mkdirSync(path.join(root, 'tools'), { recursive: true })
  fs.mkdirSync(path.join(fixtures, 'data'), { recursive: true })
  fs.mkdirSync(temporary)
  fs.copyFileSync(launcherSource, path.join(root, 'tools', 'devrun.sh'))
  fs.writeFileSync(path.join(fixtures, 'data', 'shadow'), 'fixture shadow\n')
  fs.writeFileSync(path.join(fixtures, 'data', 'config'), 'fixture config\n')
  const service = `#!${process.execPath}
${common}
const name = path.basename(process.argv[1]);
const fields = { cwd: process.cwd() };
if (name !== 'vminfod') {
  fields.auth = process.env.EXEC_AUTH_FILE;
  fields.tokenValid = /^[0-9a-f]{64}\\n$/.test(fs.readFileSync(fields.auth, 'utf8'));
  fields.tokenMode = fs.statSync(fields.auth).mode & 0o777;
  fields.runtimeMode = fs.statSync(path.dirname(fields.auth)).mode & 0o777;
  fields.shadow = process.env.SHADOW_PATH;
  fields.config = process.env.GZ_CONFIG_PATH;
  fields.mockPath = process.env.PATH.split(path.delimiter)[0];
}
record(name, fields);
console.error(name + ' early startup output');
if (name === 'smartos_ui_executor' && process.env.SUPERVISOR_MODE === 'early-exit') {
  setTimeout(() => process.exit(7), 75);
} else {
  setInterval(() => {}, 1000);
}
`
  executable(path.join(fixtures, 'mock', 'vminfod'), service)
  executable(path.join(root, 'target', 'debug', 'smartos_ui_executor'), service)
  executable(path.join(root, 'target', 'debug', 'smartos_ui'), service)
  executable(path.join(root, 'ui', 'assets', 'node_modules', '.bin', 'bunyan'), `#!${process.execPath}
${common}
record('bunyan');
if (process.env.SUPERVISOR_MODE === 'bunyan-exit') process.exit(9);
process.stdin.on('data', chunk => process.stdout.write(chunk));
`)
  executable(path.join(bin, 'tail'), `#!/bin/bash
printf '%s\\n' "$$" > "$SUPERVISOR_TAIL_PID"
exec "$SUPERVISOR_REAL_TAIL" "$@"
`)
  executable(path.join(bin, 'openssl'), `#!${process.execPath}
${common}
const args = process.argv.slice(2);
record('openssl-' + args[0]);
if (args[0] === 'rand') {
  if (args.join(' ') !== 'rand -hex 32') process.exit(2);
  process.stdout.write('a'.repeat(64) + '\\n');
} else if (args[0] === 'req') {
  if (process.env.SUPERVISOR_MODE === 'tls-failure') {
    console.error('fixture certificate failure');
    process.exit(12);
  }
  fs.writeFileSync(args[args.indexOf('-keyout') + 1], 'fixture key');
  fs.writeFileSync(args[args.indexOf('-out') + 1], 'fixture certificate');
} else process.exit(2);
`)
  executable(path.join(bin, 'curl'), `#!${process.execPath}
${common}
const args = process.argv.slice(2);
const url = args[args.length - 1];
if (url.startsWith('http:')) {
  const config = args[args.indexOf('--config') + 1];
  if (url !== 'http://127.0.0.1:8881/ping' ||
      !/^header = "Authorization: Bearer [0-9a-f]{64}"\\n$/.test(fs.readFileSync(config, 'utf8')) ||
      (fs.statSync(config).mode & 0o777) !== 0o600) process.exit(3);
} else if (url !== 'https://127.0.0.1:4443/ping') process.exit(3);
if (process.env.SUPERVISOR_MODE === 'early-exit') process.exit(22);
process.stdout.write(JSON.stringify({ executor: true, vminfod: true }));
`)
  const env = {
    ...process.env,
    PATH: `${bin}${path.delimiter}${process.env.PATH}`,
    TMPDIR: temporary,
    SUPERVISOR_NODE: process.execPath,
    SUPERVISOR_RECORD: path.join(base, 'children.jsonl'),
    SUPERVISOR_TAIL_PID: path.join(base, 'tail.pid'),
    SUPERVISOR_REAL_TAIL: realTail,
    SUPERVISOR_MODE: mode,
    SUPERVISOR_LAUNCHER: path.join(root, 'tools', 'devrun.sh'),
    SUPERVISOR_LAUNCHER_PID: path.join(base, 'launcher.pid'),
    EXEC_BIND_ADDRESS: '127.0.0.1:8881',
    UI_BIND_HTTPS_ADDRESS: '127.0.0.1:4443'
  }
  delete env.CERT_FILE
  delete env.KEY_FILE
  delete env.DEV_FIXTURE_DIR
  if (supplied) env.DEV_FIXTURE_DIR = fixtures
  t.after(() => fs.rmSync(base, { recursive: true, force: true }))
  return { base, root, fixtures, temporary, env }
}

function records (f) {
  if (!fs.existsSync(f.env.SUPERVISOR_RECORD)) return []
  return fs.readFileSync(f.env.SUPERVISOR_RECORD, 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line))
}

async function until (predicate, diagnostic) {
  const deadline = Date.now() + 5000
  while (!predicate()) {
    assert.ok(Date.now() < deadline, diagnostic())
    await new Promise(resolve => setTimeout(resolve, 20))
  }
}

function launch (t, f) {
  // The sentinel shares the launcher's process group, but the test runner does
  // not: a regression to kill 0 must fail this test without killing node:test.
  const wrapper = `
"$SUPERVISOR_NODE" -e 'setInterval(() => {}, 1000)' &
sentinel=$!
trap 'kill "$sentinel" 2>/dev/null; wait "$sentinel" 2>/dev/null' EXIT
bash "$SUPERVISOR_LAUNCHER" &
launcher=$!
printf '%s\\n' "$launcher" > "$SUPERVISOR_LAUNCHER_PID"
wait "$launcher"
status=$?
if kill -0 "$sentinel" 2>/dev/null; then
  echo sentinel-survived
else
  echo sentinel-lost >&2
  exit 99
fi
exit "$status"
`
  const child = spawn('bash', ['-c', wrapper], { cwd: f.base, env: f.env, detached: true })
  let output = ''
  child.stdout.on('data', data => { output += data })
  child.stderr.on('data', data => { output += data })
  const done = new Promise((resolve, reject) => {
    child.on('error', reject)
    child.on('close', (code, signal) => resolve({ code, signal }))
  })
  t.after(() => {
    try { process.kill(-child.pid, 'SIGKILL') } catch (error) {
      if (error.code !== 'ESRCH') throw error
    }
  })
  return {
    done,
    output: () => output,
    signal: signal => process.kill(Number(fs.readFileSync(f.env.SUPERVISOR_LAUNCHER_PID, 'utf8')), signal)
  }
}

function assertCleanShutdown (f, run) {
  assert.match(run.output(), /sentinel-survived/)
  const logs = run.output().match(/Development logs \(retained after exit\): (.+)/)[1]
  assert.ok(fs.statSync(logs).isDirectory())
  assert.equal(fs.statSync(logs).mode & 0o777, 0o700)
  assert.deepEqual(fs.readdirSync(f.temporary), [path.basename(logs)])
  const owned = records(f).filter(record => !record.name.startsWith('openssl-'))
  if (fs.existsSync(f.env.SUPERVISOR_TAIL_PID)) {
    owned.push({ pid: Number(fs.readFileSync(f.env.SUPERVISOR_TAIL_PID, 'utf8')) })
  }
  for (const { pid } of owned) {
    assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' }, `owned child ${pid} still exists`)
  }
  assert.equal(fs.readFileSync(path.join(f.fixtures, 'data', 'shadow'), 'utf8'), 'fixture shadow\n')
  assert.equal(fs.readFileSync(path.join(f.fixtures, 'data', 'config'), 'utf8'), 'fixture config\n')
  return logs
}

test('early executor failure retains diagnostics, reaps children, and leaves an unrelated sentinel alive', { timeout: 10000 }, async t => {
  const f = fixture(t, 'early-exit', true)
  const run = launch(t, f)
  const result = await run.done
  assert.equal(result.code, 1, run.output())
  assert.match(run.output(), /executor exited unexpectedly \(status 7\)/)
  const logs = assertCleanShutdown(f, run)
  assert.match(fs.readFileSync(path.join(logs, 'executor.log'), 'utf8'), /smartos_ui_executor early startup output/)
})

test('healthy startup uses private shared credentials, absolute fixture paths, and supervises later executor exit', { timeout: 10000 }, async t => {
  const f = fixture(t, 'healthy', true)
  const run = launch(t, f)
  await until(() => /Development services ready: https:\/\/127.0.0.1:4443/.test(run.output()) && records(f).filter(r => ['smartos_ui_executor', 'smartos_ui', 'vminfod', 'bunyan'].includes(r.name)).length === 4, run.output)
  const children = records(f)
  const executor = children.find(r => r.name === 'smartos_ui_executor')
  const ui = children.find(r => r.name === 'smartos_ui')
  assert.equal(ui.auth, executor.auth)
  for (const child of [executor, ui]) {
    assert.equal(child.tokenValid, true)
    assert.equal(child.tokenMode, 0o600)
    assert.equal(child.runtimeMode, 0o700)
  }
  assert.equal(executor.shadow, path.join(f.fixtures, 'data', 'shadow'))
  assert.equal(executor.config, path.join(f.fixtures, 'data', 'config'))
  assert.equal(executor.mockPath, path.join(f.fixtures, 'mock'))
  assert.equal(children.find(r => r.name === 'vminfod').cwd, path.join(f.fixtures, 'mock'))
  process.kill(executor.pid, 'SIGTERM')
  assert.equal((await run.done).code, 1, run.output())
  assertCleanShutdown(f, run)
})

test('TERM cleans only the owned runtime directory and leaves default fixtures and retained logs', { timeout: 10000 }, async t => {
  const f = fixture(t, 'healthy')
  const run = launch(t, f)
  await until(() => /Development services ready:/.test(run.output()), run.output)
  run.signal('SIGTERM')
  assert.equal((await run.done).code, 143, run.output())
  assertCleanShutdown(f, run)
})

test('Bunyan failure is supervised rather than leaving services running', { timeout: 10000 }, async t => {
  const f = fixture(t, 'bunyan-exit')
  const run = launch(t, f)
  assert.equal((await run.done).code, 1, run.output())
  assert.match(run.output(), /Bunyan exited unexpectedly \(status 9\)/)
  assertCleanShutdown(f, run)
})

test('missing TLS key regenerates the pair and generation failure stops before child startup', { timeout: 10000 }, async t => {
  const f = fixture(t, 'tls-failure')
  f.env.CERT_FILE = path.join(f.base, 'existing-cert.pem')
  f.env.KEY_FILE = path.join(f.base, 'missing-key.pem')
  fs.writeFileSync(f.env.CERT_FILE, 'existing certificate')
  const run = launch(t, f)
  assert.equal((await run.done).code, 1, run.output())
  assert.match(run.output(), /TLS generation failed/)
  assert.ok(records(f).some(record => record.name === 'openssl-req'))
  assert.ok(records(f).every(record => record.name.startsWith('openssl-')))
  const logs = assertCleanShutdown(f, run)
  assert.match(fs.readFileSync(path.join(logs, 'tls.log'), 'utf8'), /fixture certificate failure/)
})
