#!/usr/bin/env node
'use strict'

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

process.umask(0o077)
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'smartos-ui-browser-'))
try {
  const source = path.join(__dirname, 'data')
  fs.cpSync(path.join(__dirname, 'mock'), path.join(root, 'mock'), { recursive: true })
  fs.cpSync(source, path.join(root, 'data'), {
    recursive: true,
    filter: file => {
      const relative = path.relative(source, file)
      return !/^db[/\\](?:vm|img)[/\\]/.test(relative) || path.basename(file) === '.gitkeep'
    }
  })
  for (const [suffix, type, os] of [['101', 'zone-dataset', 'smartos'], ['102', 'zvol', 'linux']]) {
    const uuid = `00000000-0000-0000-0000-000000000${suffix}`
    const manifest = { v: 2, uuid, name: `ui-regression-${suffix}`, version: '1', state: 'active', type, os }
    if (type === 'zvol') Object.assign(manifest, { image_size: 10240, users: [{ name: 'root' }] })
    fs.writeFileSync(path.join(root, 'data/db/img', `${uuid}.json`), JSON.stringify({ manifest }))
  }
  // Keep the copied real mocks and their useful validation/create delays.
  fs.renameSync(path.join(root, 'mock/vmadm'), path.join(root, 'mock/vmadm.real'))
  fs.writeFileSync(path.join(root, 'mock/vmadm'), `#!/bin/bash
umask 077
here=$(cd "$(dirname "$0")" && pwd) || exit 1
if [[ "$1" != create ]]; then
    exec "$here/vmadm.real" "$@"
fi
payload=$(mktemp "$here/../data/create.XXXXXX") || exit 1
trap 'rm -f -- "$payload"' EXIT
cat > "$payload" || exit 1
if node -e 'const p=JSON.parse(require("node:fs").readFileSync(process.argv[1])); process.exit(p.customer_metadata?.["ui-regression-force-create-failure"] === true ? 0 : 1)' "$payload"; then
    echo 'Fixture command rejected creation' >&2
    exit 1
fi
"$here/vmadm.real" "$@" < "$payload"
`, { mode: 0o700 })
  fs.renameSync(path.join(root, 'mock/imgadm'), path.join(root, 'mock/imgadm.real'))
  fs.writeFileSync(path.join(root, 'mock/imgadm'), `#!/bin/bash
here=$(cd "$(dirname "$0")" && pwd) || exit 1
if [[ "$1" == avail ]]; then
    printf '[]\\n'
    exit 0
fi
exec "$here/imgadm.real" "$@"
`, { mode: 0o700 })
  process.stdout.write(`${root}\n`)
} catch (error) {
  fs.rmSync(root, { recursive: true, force: true })
  throw error
}
