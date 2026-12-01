'use strict'

const assert = require('node:assert/strict')
const { spawn, spawnSync } = require('node:child_process')
const { createHash } = require('node:crypto')
const fs = require('node:fs')
const http = require('node:http')
const https = require('node:https')
const os = require('node:os')
const path = require('node:path')
const { test } = require('node:test')
const { gzipSync } = require('node:zlib')

const repository = path.resolve(__dirname, '..')
const installer = path.join(repository, 'tools/uiadm.sh')
const version = '20261130T000000Z-master-gfixture'
const basename = `smartos-ui-${version}.tar.gz`
const releasePath = `/${version}/smartos-ui/${basename}`
const files = [
  'root/opt/smartos/ui/bin/ui',
  'root/opt/smartos/ui/bin/executor',
  'root/opt/smartos/ui/bin/ui.sh',
  'root/opt/smartdc/bin/uiadm',
  'root/var/svc/manifest/site/smartos-ui.xml',
  'root/var/svc/manifest/site/smartos-ui-executor.xml'
]
const quote = value => `'${String(value).replaceAll("'", "'\\''")}'`

function put (name, value, mode = 0o600) {
  fs.mkdirSync(path.dirname(name), { recursive: true, mode: 0o700 })
  fs.writeFileSync(name, value, { mode })
  fs.chmodSync(name, mode)
  return name
}

function temporary (t) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'smartos-delivery-'))
  t.after(() => fs.rmSync(directory, { force: true, recursive: true }))
  return directory
}

function run (program, args, options = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(program, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      ...options,
      env: { ...process.env, ...options.env }
    })
    let stdout = ''
    let stderr = ''
    child.stdout.on('data', data => { stdout += data })
    child.stderr.on('data', data => { stderr += data })
    const timer = setTimeout(() => child.kill('SIGKILL'), 15000)
    child.once('error', error => { clearTimeout(timer); reject(error) })
    child.once('close', (status, signal) => {
      clearTimeout(timer)
      resolve({ status, signal, stdout, stderr })
    })
  })
}

// Entries are real POSIX ustar records. Building their headers explicitly lets
// malformed fixtures include links, duplicate names and traversal verbatim.
function archive (entries = validEntries()) {
  const blocks = []
  for (const entry of entries) {
    const header = Buffer.alloc(512)
    const data = Buffer.from(entry.data || '')
    const field = (offset, length, value) => header.write(String(value), offset, length, 'ascii')
    const octal = (offset, length, value) => field(offset, length, value.toString(8).padStart(length - 1, '0') + '\0')
    field(0, 100, entry.name)
    octal(100, 8, entry.type === '5' ? 0o777 : 0o6777)
    octal(108, 8, 12345)
    octal(116, 8, 12345)
    octal(124, 12, data.length)
    octal(136, 12, 0)
    field(148, 8, '        ')
    field(156, 1, entry.type || '0')
    field(157, 100, entry.link || '')
    field(257, 6, 'ustar\0')
    field(263, 2, '00')
    const sum = header.reduce((total, byte) => total + byte, 0)
    field(148, 8, sum.toString(8).padStart(6, '0') + '\0 ')
    blocks.push(header, data, Buffer.alloc((512 - (data.length % 512)) % 512))
  }
  blocks.push(Buffer.alloc(1024))
  return gzipSync(Buffer.concat(blocks))
}

function validEntries () {
  const directories = new Set(['root/'])
  for (const name of files) {
    let parent = path.posix.dirname(name)
    while (parent !== '.') {
      directories.add(parent + '/')
      parent = path.posix.dirname(parent)
    }
  }
  return [
    ...[...directories].map(name => ({ name, type: '5' })),
    ...files.map(name => ({ name, data: name.endsWith('.xml') ? '<service_bundle/>\n' : '#!/bin/sh\necho fixture\n' }))
  ]
}

function checksum (bytes, name = basename) {
  return `${createHash('sha256').update(bytes).digest('hex')}  ${name}\n`
}

function succeeded (result) {
  assert.equal(result.signal, null, result.stderr)
  assert.equal(result.status, 0, result.stderr + result.stdout)
}

function failed (result) {
  assert.notEqual(result.status, 0, result.stderr + result.stdout)
  assert.equal(result.signal, null, 'installer must report failure without hanging')
  assert.doesNotMatch(result.stdout + result.stderr, /Service running at|installed successfully|Release \S+ installed in/i)
}

// Never source the installer with implicit root/platform commands available.
// Calls under test are deliberately conditional, disabling Bash's implicit
// errexit behavior so an ignored external failure cannot appear successful.
const source = `
zonename() { echo 'unexpected host zonename' >&2; return 91; }
bootparams() { echo 'unexpected host bootparams' >&2; return 91; }
sysinfo() { echo 'unexpected host sysinfo' >&2; return 91; }
source ${quote(installer)} || exit $?
set +e
vtar() { command tar "$@"; }
vsvccfg() { echo 'unexpected host SMF' >&2; return 92; }
vsvcadm() { echo 'unexpected host SMF' >&2; return 92; }
svcs() { echo 'unexpected host SMF' >&2; return 92; }
# Ownership is the only host capability modeled here. Real path, symlink,
# mode, token and archive checks still execute; no host file may be chowned.
ls() {
  local target="\${!#}" line permissions links uid gid rest
  if [[ $target == "\${TMPDIR:-/tmp}"/* || $target == ${quote(path.join(os.tmpdir(), 'smartos-delivery-'))}* ]]; then
    line=$(command ls "$@") || return $?
    read -r permissions links uid gid rest <<< "$line"
    printf '%s %s 0 %s %s\\n' "$permissions" "$links" "$gid" "$rest"
  else
    command ls "$@"
  fi
}
chown() {
  local arg
  for arg in "$@"; do
    case "$arg" in
      -*|root|root:root|0|0:0|nobody|nobody:0|nobody:nobody|nobody:root) ;;
      "\${TMPDIR:-/tmp}"/*|${quote(path.join(os.tmpdir(), 'smartos-delivery-'))}*) ;;
      *) printf 'refusing nonfixture chown: %s\\n' "$arg" >&2; return 93 ;;
    esac
  done
}
mktemp() {
  local arg args=()
  for arg in "$@"; do
    case "$arg" in /var/tmp/*) arg="$TMPDIR/\${arg##*/}";; esac
    args+=("$arg")
  done
  command mktemp "\${args[@]}"
}
[[ -z \${TRACE:-} ]] || set -x
`

async function shell (body, options = {}) {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'smartos-delivery-shell-'))
  try {
    const result = await run('bash', ['-c', source + '\n' + body], { ...options, env: { ...options.env, TMPDIR: scratch, NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost' } })
    return { ...result, scratchEntries: fs.readdirSync(scratch) }
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true })
  }
}

function conditional (command) {
  return `if ${command}; then exit 0; else status=$?; exit "$status"; fi`
}

async function listen (t, server) {
  await new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(0, '127.0.0.1', resolve)
  })
  t.after(() => new Promise(resolve => {
    server.close(resolve)
    server.closeAllConnections()
  }))
  return server.address().port
}

function openssl (...args) {
  const result = spawnSync('openssl', args, { encoding: 'utf8' })
  assert.equal(result.status, 0, result.stderr)
}

async function transport (t) {
  const directory = temporary(t)
  const ca = path.join(directory, 'ca.pem')
  const key = path.join(directory, 'server.key')
  const cert = path.join(directory, 'server.pem')
  openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=Delivery Test CA', '-keyout', path.join(directory, 'ca.key'), '-out', ca)
  openssl('req', '-new', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=localhost', '-keyout', key, '-out', path.join(directory, 'server.csr'))
  const extension = put(path.join(directory, 'extensions'), 'subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\n')
  openssl('x509', '-req', '-in', path.join(directory, 'server.csr'), '-CA', ca, '-CAkey', path.join(directory, 'ca.key'), '-CAcreateserial', '-days', '1', '-extfile', extension, '-out', cert)
  const routes = new Map()
  const requests = []
  const handler = (req, res) => {
    requests.push({ url: req.url, authorization: req.headers.authorization })
    const route = routes.get(req.url)
    if (!route) { res.writeHead(404); res.end('not found'); return }
    res.writeHead(route.status || 200, route.headers || {})
    res.end(route.body)
  }
  const port = await listen(t, https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) }, handler))
  const httpRequests = []
  const insecurePort = await listen(t, http.createServer((req, res) => { httpRequests.push(req.url); res.end('insecure') }))
  const origin = `https://127.0.0.1:${port}`
  const bytes = archive()
  routes.set(releasePath, { body: bytes })
  routes.set(releasePath + '.sha256', { body: checksum(bytes) })
  routes.set('/master-latest', { body: version + '\n' })
  return { directory, ca, cert, key, origin, insecurePort, requests, httpRequests, routes, bytes }
}

function downloadShell (transport, body) {
  return `URL_PREFIX=${quote(transport.origin)}\n${body}`
}

function snapshot (directory) {
  const result = {}
  const visit = current => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const name = path.join(current, entry.name)
      if (entry.isDirectory()) visit(name)
      else result[path.relative(directory, name)] = entry.isSymbolicLink() ? `link:${fs.readlinkSync(name)}` : fs.readFileSync(name).toString('base64')
    }
  }
  visit(directory)
  return result
}

function installRoot (directory, transport) {
  const root = path.join(directory, 'root')
  fs.mkdirSync(root)
  put(path.join(root, 'opt/smartos/ui/bin/ui'), 'old executable\n', 0o755)
  put(path.join(root, 'usbkey/tls/smartos_ui_cert.pem'), fs.readFileSync(transport.cert))
  put(path.join(root, 'usbkey/tls/smartos_ui_key.pem'), fs.readFileSync(transport.key))
  fs.chmodSync(path.join(root, 'usbkey/tls'), 0o700)
  return root
}

test('installer can be sourced without platform commands or dispatch', async () => {
  succeeded(await shell('printf "sourceable\\n"'))
})

test('version resolution rejects unsafe URL components and checks latest downloads', async t => {
  const fixture = await transport(t)
  const options = { env: { CURL_CA_BUNDLE: fixture.ca } }
  const result = await shell(downloadShell(fixture, 'resolve_version latest master'), options)
  succeeded(result)
  assert.equal(result.stdout.trim(), version)
  assert.equal(fixture.requests.filter(req => req.url === '/master-latest').length, 1)
  for (const component of ['', '../escape', '..', 'a/b', 'a b', 'a\tb', 'a\nb', 'a\rb']) {
    for (const [value, branch] of [[component, 'master'], [version, component]]) {
      failed(await shell(downloadShell(fixture, conditional(`resolve_version ${quote(value)} ${quote(branch)}`)), options))
    }
  }
  fixture.routes.set('/master-latest', { status: 503, body: version })
  failed(await shell(downloadShell(fixture, conditional('resolve_version latest master')), options))
  fixture.routes.set('/master-latest', { body: '../escape\n' })
  failed(await shell(downloadShell(fixture, conditional('resolve_version latest master')), options))
})

test('downloads authenticate HTTPS and reject untrusted certificates and downgrade redirects', async t => {
  const fixture = await transport(t)
  const directory = temporary(t)
  const trusted = path.join(directory, 'trusted')
  fs.mkdirSync(trusted)
  succeeded(await shell(downloadShell(fixture, conditional(`download_release ${quote(version)} ${quote(trusted)}`)), { env: { CURL_CA_BUNDLE: fixture.ca } }))
  assert.deepEqual(fs.readFileSync(path.join(trusted, basename)), fixture.bytes)
  assert.equal(fs.readFileSync(path.join(trusted, basename + '.sha256'), 'utf8'), checksum(fixture.bytes))
  const untrusted = path.join(directory, 'untrusted')
  fs.mkdirSync(untrusted)
  failed(await shell(downloadShell(fixture, conditional(`download_release ${quote(version)} ${quote(untrusted)}`)), { env: { CURL_CA_BUNDLE: '', SSL_CERT_FILE: '' } }))
  fixture.routes.set(releasePath, { status: 302, headers: { location: `http://127.0.0.1:${fixture.insecurePort}/downgrade` } })
  failed(await shell(downloadShell(fixture, conditional(`download_release ${quote(version)} ${quote(untrusted)}`)), { env: { CURL_CA_BUNDLE: fixture.ca } }))
  assert.deepEqual(fixture.httpRequests, [], 'HTTP redirect target must never be contacted')
  failed(await shell(`URL_PREFIX=${quote(`http://127.0.0.1:${fixture.insecurePort}`)}\n${conditional(`download_release ${quote(version)} ${quote(untrusted)}`)}`))
  assert.deepEqual(fixture.httpRequests, [], 'initial HTTP URLs must also be rejected')
})

test('checksum verification rejects missing, malformed, mismatched and truncated artifacts', async t => {
  const directory = temporary(t)
  const bytes = archive()
  const tarball = put(path.join(directory, basename), bytes)
  const sidecar = path.join(directory, basename + '.sha256')
  put(sidecar, checksum(bytes))
  succeeded(await shell(conditional(`verify_release ${quote(tarball)} ${quote(sidecar)} ${quote(basename)}`)))
  const cases = [
    ['missing', null],
    ['empty', ''],
    ['wrong basename', checksum(bytes, 'smartos-ui-other.tar.gz')],
    ['digest mismatch', '0'.repeat(64) + `  ${basename}\n`],
    ['truncated digest', 'a'.repeat(63) + `  ${basename}\n`],
    ['uppercase digest', 'A'.repeat(64) + `  ${basename}\n`],
    ['single-space delimiter', checksum(bytes).replace('  ', ' ')],
    ['multiple lines', checksum(bytes) + checksum(bytes)],
    ['trailing data', checksum(bytes).trimEnd() + ' extra\n']
  ]
  for (const [name, content] of cases) {
    await t.test(name, async () => {
      if (content === null) fs.rmSync(sidecar, { force: true })
      else put(sidecar, content)
      failed(await shell(conditional(`verify_release ${quote(tarball)} ${quote(sidecar)} ${quote(basename)}`)))
    })
  }
  put(sidecar, checksum(bytes))
  put(tarball, bytes.subarray(0, bytes.length >> 1))
  failed(await shell(conditional(`verify_release ${quote(tarball)} ${quote(sidecar)} ${quote(basename)}`)))
})

test('archive validation rejects every dangerous member before changing the destination', async t => {
  const fixture = await transport(t)
  const outside = put(path.join(fixture.directory, 'outside-sentinel'), 'outside sentinel\n', 0o640)
  const badArchives = [
    ['traversal', [...validEntries(), { name: 'root/../../escape', data: 'escape' }]],
    ['absolute', [...validEntries(), { name: path.join(fixture.directory, 'absolute-escape'), data: 'escape' }]],
    ['wrong prefix', [...validEntries(), { name: 'other/opt/smartos/ui/bin/ui', data: 'escape' }]],
    ['symlink', [...validEntries().filter(entry => entry.name !== files[0]), { name: files[0], type: '2', link: outside }]],
    ['hardlink', [...validEntries().filter(entry => entry.name !== files[0]), { name: files[0], type: '1', link: files[1] }]],
    ['duplicate file', [...validEntries(), { name: files[0], data: 'duplicate' }]],
    ['unexpected file', [...validEntries(), { name: 'root/opt/smartos/ui/bin/unexpected', data: 'unexpected' }]],
    ['escaped newline name', [...validEntries(), { name: 'root/opt/smartos/ui/bin/ui\nunexpected', data: 'unexpected' }]],
    ['archived logs', [...validEntries(), { name: 'root/var/log/smartos_ui.log', data: 'must not truncate logs' }]],
    ['missing required file', validEntries().filter(entry => entry.name !== files[1])],
    ['fifo', [...validEntries(), { name: files[0], type: '6' }]]
  ]
  for (const [name, entries] of badArchives) {
    await t.test(name, async t => {
      const directory = temporary(t)
      const root = installRoot(directory, fixture)
      const before = snapshot(root)
      const bytes = archive(entries)
      fixture.routes.set(releasePath, { body: bytes })
      fixture.routes.set(releasePath + '.sha256', { body: checksum(bytes) })
      failed(await shell(downloadShell(fixture, conditional(`install ${quote(version)} ${quote(root)}`)), { env: { CURL_CA_BUNDLE: fixture.ca } }))
      assert.deepEqual(snapshot(root), before, 'untrusted archive must not alter live files')
      assert.equal(fs.readFileSync(outside, 'utf8'), 'outside sentinel\n')
      assert.equal(fs.statSync(outside).mode & 0o777, 0o640)
      assert.equal(fs.existsSync(path.join(fixture.directory, 'absolute-escape')), false)
      assert.equal(fs.existsSync(path.join(directory, 'escape')), false)
    })
  }
  await t.test('truncated tar with its own matching checksum', async t => {
    const directory = temporary(t)
    const root = installRoot(directory, fixture)
    const before = snapshot(root)
    const bytes = fixture.bytes.subarray(0, fixture.bytes.length >> 1)
    fixture.routes.set(releasePath, { body: bytes })
    fixture.routes.set(releasePath + '.sha256', { body: checksum(bytes) })
    failed(await shell(downloadShell(fixture, conditional(`install ${quote(version)} ${quote(root)}`)), { env: { CURL_CA_BUNDLE: fixture.ca } }))
    assert.deepEqual(snapshot(root), before)
  })
})

test('bad downloads and checksums fail before live files change', async t => {
  const fixture = await transport(t)
  for (const [name, archiveRoute, checksumRoute] of [
    ['download failure', { status: 503 }, { body: checksum(fixture.bytes) }],
    ['missing checksum', { body: fixture.bytes }, { status: 404 }],
    ['malformed checksum', { body: fixture.bytes }, { body: 'not a checksum\n' }],
    ['wrong archive name', { body: fixture.bytes }, { body: checksum(fixture.bytes, 'wrong.tar.gz') }],
    ['mismatched checksum', { body: fixture.bytes }, { body: checksum(Buffer.from('different')) }]
  ]) {
    await t.test(name, async t => {
      const directory = temporary(t)
      const root = installRoot(directory, fixture)
      const before = snapshot(root)
      fixture.routes.set(releasePath, archiveRoute)
      fixture.routes.set(releasePath + '.sha256', checksumRoute)
      failed(await shell(downloadShell(fixture, conditional(`install ${quote(version)} ${quote(root)}`)), { env: { CURL_CA_BUNDLE: fixture.ca } }))
      assert.deepEqual(snapshot(root), before)
    })
  }
})

test('alternate-root reinstall preserves credentials, TLS and log contents without host SMF', async t => {
  const fixture = await transport(t)
  const directory = temporary(t)
  const root = installRoot(directory, fixture)
  const uiLog = put(path.join(root, 'var/log/smartos_ui.log'), 'UI sentinel\n')
  const executorLog = put(path.join(root, 'var/log/smartos_ui_executor.log'), 'executor sentinel\n')
  const certBefore = fs.readFileSync(path.join(root, 'usbkey/tls/smartos_ui_cert.pem'))
  const keyBefore = fs.readFileSync(path.join(root, 'usbkey/tls/smartos_ui_key.pem'))
  const options = { env: { CURL_CA_BUNDLE: fixture.ca } }
  const command = downloadShell(fixture, conditional(`install ${quote(version)} ${quote(root + '/')}`))
  const first = await shell(command, { env: { ...options.env, TRACE: '1' } })
  succeeded(first)
  assert.deepEqual(first.scratchEntries, [], 'private installation staging must be cleaned on exit')
  const tokenPath = path.join(root, 'usbkey/tls/smartos_ui_executor.token')
  const token = fs.readFileSync(tokenPath, 'utf8')
  assert.match(token, /^[0-9a-f]{64}\n$/)
  assert.doesNotMatch(first.stdout + first.stderr, new RegExp(token.trim()))
  assert.equal(fs.statSync(tokenPath).mode & 0o777, 0o600)
  for (const file of files) {
    const destination = path.join(root, file.slice('root/'.length))
    assert.equal(fs.readFileSync(destination, 'utf8'), validEntries().find(entry => entry.name === file).data)
    assert.equal(fs.statSync(destination).mode & 0o7777, file.endsWith('.xml') ? 0o644 : 0o755)
  }
  assert.equal(fs.existsSync(root + 'usbkey'), false)
  assert.equal(fs.existsSync(path.join(root, 'opt/smartos/ui/smartos_ui_executor.token')), false)
  const traced = await shell(command, { env: { ...options.env, TRACE: '1' } })
  succeeded(traced)
  assert.deepEqual(traced.scratchEntries, [], 'reinstallation staging must be cleaned on exit')
  assert.doesNotMatch(traced.stdout + traced.stderr, new RegExp(token.trim()))
  assert.equal(fs.readFileSync(tokenPath, 'utf8'), token)
  assert.deepEqual(fs.readFileSync(path.join(root, 'usbkey/tls/smartos_ui_cert.pem')), certBefore)
  assert.deepEqual(fs.readFileSync(path.join(root, 'usbkey/tls/smartos_ui_key.pem')), keyBefore)
  assert.equal(fs.readFileSync(uiLog, 'utf8'), 'UI sentinel\n')
  assert.equal(fs.readFileSync(executorLog, 'utf8'), 'executor sentinel\n')
  assert.equal(fs.statSync(uiLog).mode & 0o777, 0o600)
  assert.equal(fs.statSync(executorLog).mode & 0o777, 0o600)
})

test('credential provisioning rejects malformed, linked and unsafe existing files', async t => {
  for (const [name, setup] of [
    ['malformed', token => put(token, 'not a token\n')],
    ['extra newline', token => put(token, 'a'.repeat(64) + '\n\n')],
    ['uppercase', token => put(token, 'A'.repeat(64) + '\n')],
    ['group readable', token => put(token, 'a'.repeat(64) + '\n', 0o640)],
    ['world readable', token => put(token, 'a'.repeat(64) + '\n', 0o604)],
    ['symlink', token => { put(token + '.target', 'a'.repeat(64) + '\n'); fs.symlinkSync(token + '.target', token) }],
    ['nonregular directory', token => fs.mkdirSync(token)]
  ]) {
    await t.test(name, async t => {
      const root = temporary(t)
      const token = path.join(root, 'usbkey/tls/smartos_ui_executor.token')
      fs.mkdirSync(path.dirname(token), { recursive: true, mode: 0o700 })
      setup(token)
      failed(await shell(conditional(`provision_executor_credential ${quote(root)}`)))
    })
  }
  await t.test('shared TLS parent must not be writable by group or others', async t => {
    const root = temporary(t)
    fs.mkdirSync(path.join(root, 'usbkey/tls'), { recursive: true, mode: 0o777 })
    fs.chmodSync(path.join(root, 'usbkey/tls'), 0o777)
    failed(await shell(conditional(`provision_executor_credential ${quote(root)}`)))
  })
  await t.test('token must be root-owned', async t => {
    const root = temporary(t)
    const token = path.join(root, 'usbkey/tls/smartos_ui_executor.token')
    put(token, 'a'.repeat(64) + '\n')
    fs.chmodSync(path.dirname(token), 0o700)
    failed(await shell(`
ls() {
  local line permissions links uid gid rest target="\${!#}"
  line=$(command ls "$@") || return $?
  read -r permissions links uid gid rest <<< "$line"
  if [[ $target == ${quote(token)} ]]; then uid=1000; else uid=0; fi
  printf '%s %s %s %s %s\\n' "$permissions" "$links" "$uid" "$gid" "$rest"
}
${conditional(`provision_executor_credential ${quote(root)}`)}
`))
  })
})

test('TLS creation and extraction failures propagate even through conditional callers', async t => {
  const fixture = await transport(t)
  const directory = temporary(t)
  const root = installRoot(directory, fixture)
  const options = { env: { CURL_CA_BUNDLE: fixture.ca } }
  const before = snapshot(root)
  failed(await shell(downloadShell(fixture, `vtar() { return 73; }\n${conditional(`install ${quote(version)} ${quote(root)}`)}`), options))
  assert.deepEqual(snapshot(root), before)
  const extractionMarker = path.join(directory, 'extract-attempted')
  failed(await shell(downloadShell(fixture, `
vtar() {
  local arg
  for arg in "$@"; do
    if [[ $arg == --extract || $arg == -x* || $arg == -?x* ]]; then
      printf 'called\\n' > ${quote(extractionMarker)}
      return 73
    fi
  done
  command tar "$@"
}
${conditional(`install ${quote(version)} ${quote(root)}`)}
`), options))
  assert.equal(fs.existsSync(extractionMarker), true, 'fixture must fail actual extraction, not just listing')
  assert.deepEqual(snapshot(root), before)
  fs.rmSync(path.join(root, 'usbkey/tls/smartos_ui_key.pem'))
  failed(await shell(`openssl() { return 74; }\n${conditional(`ensure_tls ${quote(root)}`)}`))
  failed(await shell(downloadShell(fixture, `openssl() { if [[ $1 == req ]]; then return 74; else command openssl "$@"; fi; }\n${conditional(`install ${quote(version)} ${quote(root)}`)}`), options))
})

// These are external SMF command adapters only: production install_services,
// remove_services and wait_service_online retain all ordering/error logic.
function smfAdapters (directory, { initial = 'online', failure = '', failureService = '', states = [] } = {}) {
  const events = path.join(directory, 'smf-events')
  const counter = path.join(directory, 'smf-count')
  return `
SMF_EVENTS=${quote(events)}
SMF_COUNT=${quote(counter)}
vsvccfg() {
  printf 'svccfg %s\\n' "$*" >> "$SMF_EVENTS"
  if [[ ${quote(failure)} == "svccfg $1" ]]; then
    [[ -n ${quote(failureService)} && "\${!#}" != *${quote(failureService)} ]] || return 77
  fi
  return 0
}
vsvcadm() {
  printf 'svcadm %s\\n' "$*" >> "$SMF_EVENTS"
  if [[ ${quote(failure)} == "svcadm $1" ]]; then
    [[ -n ${quote(failureService)} && "\${!#}" != *${quote(failureService)} ]] || return 77
  fi
  return 0
}
svcs() {
  printf 'svcs %s\\n' "$*" >> "$SMF_EVENTS"
  if [[ $1 == -xv ]]; then printf 'fixture diagnostics\\n'; return 0; fi
  local count=0
  [[ ! -f "$SMF_COUNT" ]] || read -r count < "$SMF_COUNT"
  printf '%s\\n' "$((count + 1))" > "$SMF_COUNT"
  local states=(${states.map(quote).join(' ')})
  local state=${quote(initial)}
  if (( \${#states[@]} > 0 )); then
    if (( count < \${#states[@]} )); then state=\${states[count]}; else state=\${states[-1]}; fi
  fi
  if [[ $state == absent ]]; then return 1; fi
  printf '%s\\n' "$state"
}
`
}

test('SMF operations activate executor before UI and propagate every failed command', async t => {
  const directory = temporary(t)
  succeeded(await shell(smfAdapters(directory) + '\n' + conditional('install_services')))
  const lines = fs.readFileSync(path.join(directory, 'smf-events'), 'utf8').trim().split('\n')
  const mutations = lines.filter(line => /^svccfg |^svcadm /.test(line))
  const executorLast = mutations.findLastIndex(line => line.includes('smartos-ui-executor'))
  const uiFirst = mutations.findIndex(line => /smartos-ui(?:\.xml)?$/.test(line))
  assert.ok(executorLast >= 0 && uiFirst > executorLast, mutations.join('\n'))
  assert.ok(mutations.some(line => line.startsWith('svcadm enable') && line.includes('executor')))
  assert.ok(mutations.some(line => line.startsWith('svcadm restart') && line.includes('executor')))
  for (const [failures, command] of [
    [['svccfg import', 'svcadm restart', 'svcadm enable'], 'install_services'],
    [['svcadm disable', 'svccfg delete'], 'remove_services'],
    [['svcadm disable'], 'stop_services']
  ]) {
    for (const failure of failures) {
      for (const service of ['smartos-ui-executor', 'smartos-ui']) {
        await t.test(`${command}: ${failure} ${service}`, async t => {
          const directory = temporary(t)
          const failureService = failure === 'svccfg import' ? service + '.xml' : service
          failed(await shell(smfAdapters(directory, { failure, failureService }) + '\n' + conditional(command)))
        })
      }
    }
  }
  await t.test('fresh services progress from absent to online', async t => {
    const directory = temporary(t)
    succeeded(await shell(smfAdapters(directory, { states: ['absent', 'online', 'absent', 'online'] }) + '\n' + conditional('install_services')))
  })
})

test('SMF readiness handles absent-to-online, maintenance, degraded and bounded timeout', async t => {
  for (const [name, options, timeout, expectSuccess] of [
    ['absent to online', { states: ['absent', 'offline', 'online'] }, 4, true],
    ['maintenance', { initial: 'maintenance' }, 3, false],
    ['degraded', { initial: 'degraded' }, 3, false],
    ['timeout', { initial: 'offline' }, 1, false]
  ]) {
    await t.test(name, async t => {
      const directory = temporary(t)
      const result = await shell(smfAdapters(directory, options) + '\n' + conditional('wait_service_online "$EXECUTOR_FMRI" ' + timeout))
      if (expectSuccess) succeeded(result)
      else {
        failed(result)
        assert.match(result.stdout + result.stderr, /fixture diagnostics/)
        const events = fs.readFileSync(path.join(directory, 'smf-events'), 'utf8').trim().split('\n')
        assert.ok(events.length <= 8, 'failure diagnostics and polling must remain bounded')
      }
    })
  }
})

const jsonAdapter = `
json() {
  ${quote(process.execPath)} -e '
    const fs = require("node:fs");
    const args = process.argv.slice(1);
    const input = args[args.indexOf("-f") + 1];
    const health = JSON.parse(fs.readFileSync(input, "utf8"));
    if (health.executor !== true || health.vminfod !== true) process.exit(1);
  ' -- "$@"
}
`

test('readiness authenticates executor without exposing the token in argv or TRACE', async t => {
  const root = temporary(t)
  const token = '0123456789abcdef'.repeat(4)
  put(path.join(root, 'usbkey/tls/smartos_ui_executor.token'), token + '\n')
  fs.chmodSync(path.join(root, 'usbkey/tls'), 0o700)
  const headers = []
  let responseStatus = 200
  const port = await listen(t, http.createServer((req, res) => {
    headers.push(req.headers.authorization)
    if (req.headers.authorization !== `Bearer ${token}`) {
      res.writeHead(401)
      res.end('unauthorized')
      return
    }
    res.writeHead(responseStatus)
    res.end('pong')
  }))
  const inspection = `
curl() {
  local arg config='' previous=''
  for arg in "$@"; do
    if [[ $arg == *${quote(token)}* ]]; then echo 'credential exposed in curl argv' >&2; return 95; fi
    if [[ $previous == --config || $previous == -K ]]; then config=$arg; fi
    previous=$arg
  done
  [[ -n $config && -f $config ]] || { echo 'missing private curl config' >&2; return 95; }
  ${quote(process.execPath)} -e 'const fs=require("node:fs"); if ((fs.statSync(process.argv[1]).mode & 511) !== 384) process.exit(1)' "$config" || return 95
  command curl "$@"
}
`
  const command = inspection + conditional(`probe_executor_ready ${quote(root)} ${quote(`http://127.0.0.1:${port}/ping`)}`)
  const result = await shell(command, { env: { TRACE: '1' } })
  succeeded(result)
  assert.deepEqual(headers, [`Bearer ${token}`])
  assert.doesNotMatch(result.stdout + result.stderr, new RegExp(token))
  responseStatus = 503
  failed(await shell(command))
})

test('UI readiness requires both healthy backends and the installed certificate public-key pin', async t => {
  const fixture = await transport(t)
  const root = installRoot(temporary(t), fixture)
  const url = fixture.origin + '/ping'
  fixture.routes.set('/ping', { body: JSON.stringify({ executor: true, vminfod: true }) })
  succeeded(await shell(jsonAdapter + conditional(`probe_ui_ready ${quote(root)} ${quote(url)}`)))
  for (const health of [
    { executor: false, vminfod: true },
    { executor: true, vminfod: false },
    { executor: 'true', vminfod: true },
    {}
  ]) {
    fixture.routes.set('/ping', { body: JSON.stringify(health) })
    failed(await shell(jsonAdapter + conditional(`probe_ui_ready ${quote(root)} ${quote(url)}`)))
  }
  fixture.routes.set('/ping', { body: JSON.stringify({ executor: true, vminfod: true }) })
  // The CA is a valid certificate, but its public key is not the server's.
  put(path.join(root, 'usbkey/tls/smartos_ui_cert.pem'), fs.readFileSync(fixture.ca))
  failed(await shell(jsonAdapter + conditional(`probe_ui_ready ${quote(root)} ${quote(url)}`)))
})

test('final readiness coordinator propagates real executor and UI HTTP failures', async t => {
  const fixture = await transport(t)
  const root = installRoot(temporary(t), fixture)
  const token = 'a'.repeat(64)
  put(path.join(root, 'usbkey/tls/smartos_ui_executor.token'), token + '\n')
  let executorStatus = 200
  const port = await listen(t, http.createServer((req, res) => {
    res.writeHead(req.headers.authorization === `Bearer ${token}` ? executorStatus : 401)
    res.end('pong')
  }))
  fixture.routes.set('/ping', { body: JSON.stringify({ executor: true, vminfod: true }) })
  const command = jsonAdapter + `
Admin_IP=192.0.2.10
curl() {
  local arg args=()
  for arg in "$@"; do
    case "$arg" in
      http://127.0.0.1:8881/ping) arg=${quote(`http://127.0.0.1:${port}/ping`)} ;;
      https://127.0.0.1:4443/ping) arg=${quote(fixture.origin + '/ping')} ;;
    esac
    args+=("$arg")
  done
  command curl "\${args[@]}"
}
${conditional(`wait_install_ready ${quote(root)}`)}
`
  succeeded(await shell(command))
  executorStatus = 503
  failed(await shell(command))
  executorStatus = 200
  fixture.routes.set('/ping', { status: 503, body: 'unavailable' })
  failed(await shell(command))
})

function publicationFixture (t) {
  const directory = temporary(t)
  fs.copyFileSync(path.join(repository, 'Makefile'), path.join(directory, 'Makefile'))
  put(path.join(directory, 'tools/rust-bootstrap.mk'), '')
  fs.copyFileSync(installer, put(path.join(directory, 'tools/uiadm.sh'), ''))
  for (const name of ['defs', 'rust.defs', 'deps', 'rust.targ']) {
    put(path.join(directory, `deps/eng/tools/mk/Makefile.${name}`), name === 'defs'
      ? 'TOP := $(CURDIR)\nSHELL := /bin/bash\nSTAMP := fixture\nENGBLD_BITS_DIR = $(if $(BITS_DIR),$(BITS_DIR),$(TOP)/bits)\n'
      : '')
  }
  fs.copyFileSync(
    path.join(repository, 'deps/eng/tools/mk/Makefile.targ'),
    put(path.join(directory, 'deps/eng/tools/mk/Makefile.targ'), '')
  )
  const name = 'smartos-ui-fixture.tar.gz'
  const bytes = archive()
  put(path.join(directory, name), bytes)
  put(path.join(directory, name + '.sha256'), checksum(bytes, name))
  const bits = path.join(directory, 'bits-output')
  // Observe real copies, not Makefile source. A stamp visible at copy time or
  // an archive copied before its sidecar is an externally unsafe publication.
  put(path.join(directory, 'bin/cp'), `#!/bin/bash
set -e
destination=${quote(path.join(bits, 'smartos-ui'))}
[[ ! -e "$destination/latest-build-stamp" ]] || { echo 'stamp published before artifacts' >&2; exit 96; }
for arg in "$@"; do
  if [[ $arg == */smartos-ui-fixture.tar.gz ]]; then
    [[ -f "$destination/smartos-ui-fixture.tar.gz.sha256" ]] || { echo 'archive published before checksum' >&2; exit 97; }
  fi
done
exec /bin/cp "$@"
`, 0o755)
  const env = { PATH: `${path.join(directory, 'bin')}:${process.env.PATH}`, MAKEFLAGS: '', MFLAGS: '' }
  const make = target => run('make', ['-j4', '-o', 'release', target, 'STAMP=fixture', `BITS_DIR=${bits}`, 'J2_FILES='], { cwd: directory, env })
  return { directory, bits, name, bytes, make }
}

test('real release recipe produces an installable archive and exact checksum sidecar without logs', async t => {
  const fixture = publicationFixture(t)
  const target = path.join(fixture.directory, 'target')
  put(path.join(target, 'release/smartos_ui'), 'fixture-ui-executable\n', 0o755)
  put(path.join(target, 'release/smartos_ui_executor'), 'fixture-executor-executable\n', 0o755)
  fs.copyFileSync(path.join(repository, 'tools/ui.sh'), put(path.join(fixture.directory, 'tools/ui.sh'), ''))
  for (const manifest of ['smartos-ui.xml', 'smartos-ui-executor.xml']) {
    fs.copyFileSync(path.join(repository, 'smf/manifests', manifest), put(path.join(fixture.directory, 'smf/manifests', manifest), ''))
  }
  put(path.join(fixture.directory, 'bin/pigz'), '#!/bin/sh\nexec gzip -n "$@"\n', 0o755)
  fs.rmSync(path.join(fixture.directory, fixture.name))
  fs.rmSync(path.join(fixture.directory, fixture.name + '.sha256'))
  const tar = process.platform === 'sunos' ? 'gtar' : 'tar'
  succeeded(await run('make', [
    '-o', 'all', '-o', 'validate-buildenv', 'release', 'STAMP=fixture',
    `CARGO_TARGET_DIR=${target}`, `RELSTAGEDIR=${path.join(fixture.directory, 'release-stage')}`,
    `TAR=${tar}`, 'J2_FILES='
  ], {
    cwd: fixture.directory,
    env: { PATH: `${path.join(fixture.directory, 'bin')}:${process.env.PATH}`, MAKEFLAGS: '', MFLAGS: '' }
  }))
  const archivePath = path.join(fixture.directory, fixture.name)
  const checksumPath = archivePath + '.sha256'
  const bytes = fs.readFileSync(archivePath)
  assert.equal(fs.readFileSync(checksumPath, 'utf8'), checksum(bytes, fixture.name))
  const listing = await run(tar, ['-tzf', archivePath])
  succeeded(listing)
  assert.deepEqual(listing.stdout.trim().split('\n').filter(name => !name.endsWith('/')).sort(), [...files].sort())
  const staging = temporary(t)
  succeeded(await shell(conditional(`verify_release ${quote(archivePath)} ${quote(checksumPath)} ${quote(fixture.name)} &&
    extract_release ${quote(archivePath)} ${quote(staging)}`)))
  assert.equal(fs.readFileSync(path.join(staging, 'root/opt/smartos/ui/bin/ui'), 'utf8'), 'fixture-ui-executable\n')
})

test('publication copies checksum and archive into the same bits directory before writing latest', async t => {
  const fixture = publicationFixture(t)
  succeeded(await fixture.make('prepublish'))
  const destination = path.join(fixture.bits, 'smartos-ui')
  assert.deepEqual(fs.readFileSync(path.join(destination, fixture.name)), fixture.bytes)
  assert.equal(fs.readFileSync(path.join(destination, fixture.name + '.sha256'), 'utf8'), checksum(fixture.bytes, fixture.name))
  assert.deepEqual(fs.readFileSync(path.join(destination, 'uiadm.sh')), fs.readFileSync(installer))
  assert.equal(fs.readFileSync(path.join(destination, 'latest-build-stamp'), 'utf8').trim(), 'fixture')
})

test('missing publication sidecar fails without advancing the latest stamp', async t => {
  const fixture = publicationFixture(t)
  fs.rmSync(path.join(fixture.directory, fixture.name + '.sha256'))
  failed(await fixture.make('prepublish'))
  assert.equal(fs.existsSync(path.join(fixture.bits, 'smartos-ui/latest-build-stamp')), false)
  assert.equal(fs.existsSync(path.join(fixture.bits, 'smartos-ui', fixture.name)), false)
})

test('new credential directories are private while an existing shared TLS directory keeps its permissions', async t => {
  const root = temporary(t)
  succeeded(await shell(conditional(`provision_executor_credential ${quote(root)}`)))
  assert.equal(fs.statSync(path.join(root, 'usbkey')).mode & 0o777, 0o700)
  assert.equal(fs.statSync(path.join(root, 'usbkey/tls')).mode & 0o777, 0o700)
  fs.chmodSync(path.join(root, 'usbkey/tls'), 0o755)
  const tokenPath = path.join(root, 'usbkey/tls/smartos_ui_executor.token')
  const token = fs.readFileSync(tokenPath)
  succeeded(await shell(conditional(`provision_executor_credential ${quote(root)}`)))
  assert.equal(fs.statSync(path.join(root, 'usbkey/tls')).mode & 0o777, 0o755)
  assert.deepEqual(fs.readFileSync(tokenPath), token)
})

test('failed random generation never installs a credential', async t => {
  const root = temporary(t)
  failed(await shell(`openssl() { return 73; }\n${conditional(`provision_executor_credential ${quote(root)}`)}`))
  assert.equal(fs.existsSync(path.join(root, 'usbkey/tls/smartos_ui_executor.token')), false)
})

test('a missing TLS key regenerates a complete matching certificate and key', async t => {
  const fixture = await transport(t)
  const root = installRoot(temporary(t), fixture)
  const certificate = path.join(root, 'usbkey/tls/smartos_ui_cert.pem')
  const key = path.join(root, 'usbkey/tls/smartos_ui_key.pem')
  const before = fs.readFileSync(certificate)
  fs.rmSync(key)
  succeeded(await shell(conditional(`ensure_tls ${quote(root)}`)))
  assert.notDeepEqual(fs.readFileSync(certificate), before)
  const publicCertificate = await run('openssl', ['x509', '-in', certificate, '-pubkey', '-noout'])
  const publicKey = await run('openssl', ['pkey', '-in', key, '-pubout'])
  succeeded(publicCertificate)
  succeeded(publicKey)
  assert.equal(publicCertificate.stdout, publicKey.stdout)
})

test('alternate roots must be existing absolute directories', async t => {
  const directory = temporary(t)
  for (const root of ['relative/root', path.join(directory, 'missing'), put(path.join(directory, 'regular-file'), '')]) {
    const marker = path.join(directory, 'download-started')
    failed(await shell(`vcurl() { printf 'called\\n' > ${quote(marker)}; return 75; }\n${conditional(`install ${quote(version)} ${quote(root)}`)}`))
    assert.equal(fs.existsSync(marker), false, 'root validation must precede downloading')
  }
})

test('installing latest resolves the pointer once and installs that exact release', async t => {
  const fixture = await transport(t)
  const root = installRoot(temporary(t), fixture)
  const result = await shell(downloadShell(fixture, conditional(`install latest ${quote(root)}`)), { env: { CURL_CA_BUNDLE: fixture.ca } })
  succeeded(result)
  assert.equal(fixture.requests.filter(req => req.url === '/master-latest').length, 1)
  assert.equal(fixture.requests.filter(req => req.url === releasePath).length, 1)
  assert.equal(fixture.requests.filter(req => req.url === releasePath + '.sha256').length, 1)
  assert.equal(fs.readFileSync(path.join(root, 'opt/smartos/ui/bin/ui'), 'utf8'), '#!/bin/sh\necho fixture\n')
  assert.deepEqual(result.scratchEntries, [])
})

test('live-update stop ordering disables UI before executor', async t => {
  const directory = temporary(t)
  succeeded(await shell(smfAdapters(directory) + '\n' + conditional('stop_services')))
  const disabled = fs.readFileSync(path.join(directory, 'smf-events'), 'utf8').trim().split('\n').filter(line => line.startsWith('svcadm disable'))
  assert.equal(disabled.length, 2)
  assert.match(disabled[0], /smartos-ui$/)
  assert.match(disabled[1], /smartos-ui-executor$/)
})

test('valid read-only credentials without a final newline remain unchanged', async t => {
  const root = temporary(t)
  const tokenPath = path.join(root, 'usbkey/tls/smartos_ui_executor.token')
  const token = '0123456789abcdef'.repeat(4)
  put(tokenPath, token, 0o400)
  fs.chmodSync(path.dirname(tokenPath), 0o700)
  succeeded(await shell(conditional(`provision_executor_credential ${quote(root)}`)))
  assert.equal(fs.readFileSync(tokenPath, 'utf8'), token)
  assert.equal(fs.statSync(tokenPath).mode & 0o777, 0o400)
})
