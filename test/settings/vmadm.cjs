#!/usr/bin/env node
'use strict'

// Isolated Linux behavior fixture, not a SmartOS command compatibility claim.
const fs = require('node:fs')
const path = require('node:path')
const root = path.resolve(__dirname, '..')
const args = process.argv.slice(2)
const control = fs.existsSync(path.join(root, 'control.json'))
  ? JSON.parse(fs.readFileSync(path.join(root, 'control.json'), 'utf8'))
  : {}
const input = ['validate', 'update'].includes(args[0])
  ? JSON.parse(fs.readFileSync(0, 'utf8'))
  : undefined
fs.appendFileSync(path.join(root, 'calls.jsonl'), JSON.stringify({ args, input }) + '\n')
const fail = message => { console.error(message); process.exit(1) }
const vmPath = uuid => path.join(root, 'vm', `${uuid}.json`)
const read = uuid => JSON.parse(fs.readFileSync(vmPath(uuid), 'utf8'))
const write = vm => fs.writeFileSync(vmPath(vm.uuid), JSON.stringify(vm))

function validate (payload, brand) {
  for (const [field, value] of Object.entries(payload)) {
    if (field === 'alias' && typeof value === 'string') continue
    if (field === 'autoboot' && typeof value === 'boolean') continue
    if ((field === 'cpu_cap' || field === 'cpu_shares') && Number.isSafeInteger(value) && value >= 0) continue
    if (['max_physical_memory', 'max_locked_memory', 'max_swap', 'quota'].includes(field) && ['joyent', 'joyent-minimal', 'builder', 'lx'].includes(brand) && Number.isSafeInteger(value) && value >= 0) continue
    if (['ram', 'vcpus'].includes(field) && ['bhyve', 'kvm'].includes(brand) && Number.isSafeInteger(value) && value > 0) continue
    fail(`Unsupported or incorrectly typed update property: ${field}`)
  }
}

async function main () {
  switch (args[0]) {
    case 'get':
      if (control.get_error || (control.get_after_update_error && fs.existsSync(path.join(root, 'updated')))) fail('Fixture native get failed')
      console.log(JSON.stringify(read(args[1])))
      return
    case 'validate':
      if (args.length !== 3 || args[1] !== 'update' || !['joyent', 'joyent-minimal', 'builder', 'lx', 'bhyve', 'kvm'].includes(args[2])) fail('Incorrect native validation command or brand')
      validate(input, args[2])
      if (control.validate_gate) {
        fs.writeFileSync(path.join(root, 'validation-entered'), '')
        const deadline = Date.now() + 3000
        while (!fs.existsSync(path.join(root, 'validation-release'))) {
          if (Date.now() > deadline) fail('Fixture validation gate timed out')
          await new Promise(resolve => setTimeout(resolve, 5))
        }
      }
      if (control.validate_error) fail('Fixture native brand validation rejected the update')
      console.error(`VALID 'update' payload for ${args[2]} brand VMs.`)
      return
    case 'update': {
      validate(input, read(args[1]).brand)
      if (control.update_error) fail('Fixture native update failed')
      const vm = read(args[1])
      Object.assign(vm, input)
      vm.last_modified = '2026-12-01T00:00:01Z'
      write(vm)
      fs.writeFileSync(path.join(root, 'updated'), '')
      console.error(`Successfully updated VM ${vm.uuid}`)
      return
    }
    case 'start':
    case 'stop': {
      const vm = read(args[1])
      vm.state = args[0] === 'start' ? 'running' : 'stopped'
      write(vm)
      return
    }
    default:
      fail(`Unsupported fixture command: ${args[0]}`)
  }
}
main().catch(error => fail(error.message))
