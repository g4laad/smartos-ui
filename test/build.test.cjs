'use strict'

const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { test } = require('node:test')
const { gunzipSync } = require('node:zlib')

const repository = path.resolve(__dirname, '..')
const realGzip = spawnSync('sh', ['-c', 'command -v gzip'], { encoding: 'utf8' }).stdout.trim()

function put (root, name, contents, mode) {
  const file = path.join(root, name)
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, contents, { mode })
}

function fixture (t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'smartos-build-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  fs.copyFileSync(path.join(repository, 'Makefile'), path.join(root, 'Makefile'))
  put(root, 'tools/rust-bootstrap.mk', '')
  for (const name of ['defs', 'rust.defs', 'deps', 'targ', 'rust.targ']) {
    put(root, `deps/eng/tools/mk/Makefile.${name}`, name === 'defs'
      ? 'TOP := $(CURDIR)\nSTAMP := fixture\nCARGO := cargo\nCARGO_EXEC := $(TOP)/bin/cargo\n'
      : '')
  }
  for (const [name, content] of Object.entries({
    'ui/assets/package.json': '{}\n',
    'ui/assets/package-lock.json': '{}\n',
    'ui/assets/main.in.css': '@tailwind utilities;\n',
    'ui/assets/tailwind.config.js': 'module.exports = {}\n',
    'ui/assets/main.in.js': 'console.log("fixture")\n',
    'ui/assets/helper.js': 'export const helper = 1\n',
    'ui/assets/module.mjs': 'export const module = 1\n',
    'ui/templates/page.j2': '<p>fixture</p>\n',
    'ui/templates/icon.svg': '<svg></svg>\n',
    'source.rs': 'fn main() {}\n'
  })) put(root, name, content)

  const driver = `#!${process.execPath}
'use strict'
const fs = require('node:fs')
const path = require('node:path')
const { spawnSync } = require('node:child_process')
const root = process.env.FIXTURE_ROOT
const name = path.basename(process.argv[1])
const args = process.argv.slice(2)
const event = value => fs.appendFileSync(path.join(root, 'events'), value + '\\n')
const installed = () => {
  if (!fs.existsSync(path.join(root, 'ui/assets/node_modules/.installed'))) {
    event('premature:' + name)
    process.exit(90)
  }
}
if (name === 'node') {
  console.log('v22.23.5')
} else if (name === 'npm') {
  if (args[0] === '--version') console.log('10.9.9')
  else if (args[0] === 'ci' && args.includes('--omit=dev')) {
    event('install:start')
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 120)
    const bin = path.join(root, 'ui/assets/node_modules/.bin')
    fs.mkdirSync(bin, { recursive: true })
    for (const tool of ['tailwindcss', 'esbuild']) fs.copyFileSync(path.join(root, 'bin', tool), path.join(bin, tool))
    event('install:end')
  } else if (args[0] === 'run' && args[1] === 'lint') {
    installed()
    event('lint')
    if (fs.existsSync(path.join(root, 'bad-js'))) process.exit(1)
  } else { event('unexpected:npm:' + args.join(' ')); process.exit(91) }
} else if (name === 'tailwindcss' || name === 'esbuild') {
  installed()
  event(name)
  const out = name === 'tailwindcss' ? args[args.indexOf('-o') + 1] : args.find(a => a.startsWith('--outfile=')).slice(10)
  fs.writeFileSync(out, name + ':' + Date.now() + '\\n')
} else if (name === 'gzip') {
  event('gzip')
  const result = spawnSync(process.env.REAL_GZIP, args, { stdio: 'inherit' })
  process.exit(result.status === null ? 92 : result.status)
} else if (name === 'cargo') {
  event('cargo:' + args.join(' '))
  if (args[0] === 'fmt') {
    if (!args.includes('--check')) { event('unexpected:fix'); process.exit(93) }
    if (fs.existsSync(path.join(root, 'bad-rust'))) process.exit(1)
  } else if (args[0] === 'clippy') {
    installed()
    for (const output of ['main.css.gz', 'main.js.gz']) {
      if (!fs.existsSync(path.join(root, 'ui/assets', output))) process.exit(94)
    }
  } else { event('unexpected:cargo'); process.exit(95) }
} else if (name === 'git' || name === 'pkgin') {
  event('unexpected:' + name)
  process.exit(96)
}
`
  for (const tool of ['node', 'npm', 'cargo', 'tailwindcss', 'esbuild', 'gzip', 'git', 'pkgin']) {
    put(root, `bin/${tool}`, driver, 0o755)
  }
  // The production recipe uses the SmartOS GNU sed name.
  put(root, 'bin/gsed', '#!/bin/sh\nexec sed "$@"\n', 0o755)
  const env = { ...process.env, PATH: `${path.join(root, 'bin')}:${process.env.PATH}`, FIXTURE_ROOT: root, REAL_GZIP: realGzip }
  delete env.MAKEFLAGS
  delete env.MFLAGS
  const events = () => fs.existsSync(path.join(root, 'events')) ? fs.readFileSync(path.join(root, 'events'), 'utf8').trim().split('\n').filter(Boolean) : []
  const make = (...targets) => {
    const result = spawnSync('make', ['--no-print-directory', '-j4', ...targets], { cwd: root, env, encoding: 'utf8', timeout: 15000 })
    assert.ifError(result.error)
    return result
  }
  const ok = (...targets) => {
    const result = make(...targets)
    assert.equal(result.status, 0, result.stdout + result.stderr)
  }
  const outputs = () => Object.fromEntries(['main.css', 'main.js', 'main.css.gz', 'main.js.gz'].map(name => [name, fs.readFileSync(path.join(root, 'ui/assets', name))]))
  return { root, events, make, ok, outputs }
}

function count (events, name) {
  return events.filter(event => event === name).length
}

function assertOrdered (events) {
  assert.equal(count(events, 'install:start'), 1)
  assert.equal(count(events, 'install:end'), 1)
  for (const name of ['tailwindcss', 'esbuild', 'lint']) {
    if (events.includes(name)) assert.ok(events.indexOf(name) > events.indexOf('install:end'), events.join('\n'))
  }
  assert.ok(!events.some(event => /^(premature|unexpected):/.test(event)), events.join('\n'))
}

test('parallel fresh assets install once and unchanged builds preserve every output', t => {
  const f = fixture(t)
  f.ok('assets')
  assertOrdered(f.events())
  for (const name of ['tailwindcss', 'esbuild']) assert.equal(count(f.events(), name), 1)
  assert.equal(count(f.events(), 'gzip'), 2)
  const before = f.outputs()
  for (const name of ['main.css', 'main.js']) assert.deepEqual(gunzipSync(before[`${name}.gz`]), before[name])
  const events = f.events()
  f.ok('assets')
  assert.deepEqual(f.events(), events)
  assert.deepEqual(f.outputs(), before)
})

test('parallel check waits for dependencies and uses only nonfixing checks', t => {
  const f = fixture(t)
  f.ok('check')
  assertOrdered(f.events())
  assert.equal(count(f.events(), 'lint'), 1)
  assert.ok(f.events().includes('cargo:fmt --all -- --check'))
  assert.ok(f.events().includes('cargo:clippy --locked --all-targets -- -D warnings'))
})

test('template, SVG, JS and MJS inputs rebuild only their matching assets', async t => {
  const f = fixture(t)
  f.ok('assets')
  for (const [input, compiler] of [
    ['ui/templates/page.j2', 'tailwindcss'],
    ['ui/templates/icon.svg', 'tailwindcss'],
    ['ui/assets/helper.js', 'esbuild'],
    ['ui/assets/module.mjs', 'esbuild']
  ]) {
    // Ensure the edited input is strictly newer, including on coarse filesystems.
    await new Promise(resolve => setTimeout(resolve, 1100))
    const before = f.events()
    fs.appendFileSync(path.join(f.root, input), '\n')
    f.ok('assets')
    assert.deepEqual(f.events().slice(before.length), [compiler, 'gzip'])
    const after = f.events()
    f.ok('assets')
    assert.deepEqual(f.events(), after)
  }
  // A generated bundle is an input to gzip, never to its own compilation.
  await new Promise(resolve => setTimeout(resolve, 1100))
  fs.appendFileSync(path.join(f.root, 'ui/assets/main.js'), '\n')
  const before = f.events()
  f.ok('assets')
  assert.deepEqual(f.events().slice(before.length), ['gzip'])
})

test('formatting failures fail check without rewriting source', t => {
  const f = fixture(t)
  f.ok('assets')
  const files = ['ui/assets/helper.js', 'source.rs']
  for (const file of files) fs.writeFileSync(path.join(f.root, file), 'deliberately bad formatting   \n')
  const before = files.map(file => fs.readFileSync(path.join(f.root, file)))
  for (const marker of ['bad-js', 'bad-rust']) {
    put(f.root, marker, '')
    const result = f.make('check')
    assert.notEqual(result.status, 0, result.stdout + result.stderr)
    assert.deepEqual(files.map(file => fs.readFileSync(path.join(f.root, file))), before)
    fs.unlinkSync(path.join(f.root, marker))
  }
  assertOrdered(f.events())
})

test('unchanged Tailwind output still records a completed build for newer template inputs', async t => {
  const f = fixture(t)
  f.ok('assets')
  const before = f.outputs()
  put(f.root, 'ui/assets/node_modules/.bin/tailwindcss',
    '#!/bin/sh\nprintf "tailwindcss\\n" >> "$FIXTURE_ROOT/events"\n', 0o755)
  await new Promise(resolve => setTimeout(resolve, 1100))
  fs.appendFileSync(path.join(f.root, 'ui/templates/page.j2'), '\n')
  const events = f.events()
  f.ok('assets')
  assert.deepEqual(f.events().slice(events.length), ['tailwindcss', 'gzip'])
  const completed = f.events()
  f.ok('assets')
  assert.deepEqual(f.events(), completed)
  assert.deepEqual(f.outputs(), before)
})
