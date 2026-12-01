/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

import { v4 as uuidv4 } from 'uuid'
import { mergeProperties } from './provision-payload.js'
import {
  EditorView,
  EditorState,
  basicSetup,
  json,
  oneDark
} from './codemirror.mjs'

const rootSelector = '#content[data-provision-root]'
const provisioningStates = new WeakMap()

// Keep the current root's editors available to HTMX and browser integrations.
window.editors = window.editors || {}

// Ensure an input can't be lower than it's minimium
window.inputBoundToMin = ($element) => {
  const parsedValue = parseInt($element.value, 10)
  const min = $element.min || 0
  if (isNaN(parsedValue)) {
    $element.value = min
  } else {
    $element.value = parsedValue < min ? min : parsedValue
  }
}

/*
 * When vCPU is set, if there's nothing already in CPU Cap, pre-fill using
 * vCPUs. If CPU Cap has a value, set it to at least the value of vCPUs.
 */
window.vCpuOnChange = ($element) => {
  const $cpuCap = $element.closest('form').querySelector('[name=cpu_cap]')
  const vCPUs = parseInt($element.value, 10)

  if (isNaN(vCPUs)) {
    return
  }

  const cpuCapValue = vCPUs * 100

  if (!$cpuCap.value) {
    $cpuCap.value = cpuCapValue
  } else {
    const cpuCap = parseInt($cpuCap.value, 10)
    if (isNaN(cpuCap) || cpuCap < cpuCapValue) {
      $cpuCap.value = cpuCapValue
    }
  }
}

// When cloud-init data is updated, ensure it begins with "#cloud-config\n"
window.cloudInitDataOnChange = ($element) => {
  if (!$element.value) {
    return
  }
  if ($element.value === '#cloud-config') {
    $element.value = '#cloud-config\n'
  } else if (!$element.value.startsWith('#cloud-config\n')) {
    $element.value = `#cloud-config\n${$element.value}`
  }
}

/*
 * This function willl interrogate input types for a given <form> and attempt to
 * massage them into basic JSON types.
 * A data attr named data-enctype="TYPE" can be used on any element with a name
 * attr for type hinting this is especially useful for <select> elements that
 * have no type attr
 */
function encodeFormParameters ($targets, props = {}) {
  $targets.forEach($element => {
    let value = null
    switch (($element.dataset && $element.dataset.encType) || $element.type) {
      case 'number':
        try {
          value = parseInt($element.value, 10)
        } catch (e) {
          console.error(`Failed parsing number for "${$element.name}"`,
            $element.name, e)
          value = 0
        }
        break
      case 'checkbox':
        if ($element.checked) {
          value = $element.checked
        }
        break
      case 'text':
      case 'textarea':
      case 'hidden':
      default:
        value = $element.value
        break
    }
    if (value || value === 0) {
      props[$element.name] = value
    } else {
      delete props[$element.name]
    }
  })
  return props
}
/*
 * Collect all of the data from inputs on the guided form, massage it as
 * needed, merge it with the additional properties tab and then write the
 * resulting object to the final properties JSON editor.
 */
function assemblePayload (state) {
  const { root, editors } = state
  const $form = root.querySelector('form#provision')
  const props = encodeFormParameters($form.querySelectorAll('[name]:not(.nicprop)'))
  const isHvm = ['bhyve', 'kvm'].includes(props.brand)
  const nic = {}
  const field = name => $form.querySelector(`[name=${name}]`)
  const nicTag = field('nic_tag')?.value
  const $ipv4Setup = field('ipv4_setup')
  const $ipv6Setup = field('ipv6_setup')

  if (nicTag) {
    nic.nic_tag = nicTag
    nic.ips = []
  }

  if (nicTag && $ipv4Setup && $ipv4Setup.value === 'static') {
    let ip = field('ipv4_ip').value.trim()
    const gateway = field('ipv4_gateway').value.trim()
    const prefix = field('ipv4_prefix').value.trim()

    if (ip) {
      if (prefix) {
        ip = `${ip}/${prefix}`
      }
      nic.ips.push(ip)
    }

    if (gateway) {
      nic.gateways = [gateway]
    }
  } else if (nicTag && $ipv4Setup && $ipv4Setup.value === 'auto') {
    nic.ips = ['dhcp']
  }

  if (nicTag && $ipv6Setup && $ipv6Setup.value === 'static') {
    let ip = field('ipv6_ip').value.trim()
    const prefix = field('ipv6_prefix').value.trim()
    if (ip) {
      if (prefix) {
        ip = `${ip}/${prefix}`
      }
      nic.ips.push(ip)
    }
  } else if (nicTag && $ipv6Setup && $ipv6Setup.value === 'auto') {
    nic.ips.push('addrconf')
  }

  if (Object.keys(nic).length) {
    if (isHvm) {
      nic.model = 'virtio'
    }
    props.nics = [nic]
  }

  if (props.brand === 'bhyve' && props.image_uuid) {
    props.disks = [
      {
        image_uuid: props.image_uuid,
        boot: true,
        model: 'virtio',
        size: props.primary_disk_size * 1024
      }
    ]
    props.flexible_disk_size = props.primary_disk_size * 1024
    delete props.image_uuid
    delete props.primary_disk_size
  } else if (props.brand === 'kvm' && props.image_uuid) {
    props.disks = [
      {
        image_uuid: props.image_uuid,
        boot: true,
        model: 'virtio'
      }
    ]
    delete props.image_uuid
  } else if (props.disks) {
    delete props.disks
  }

  if (props.resolvers) {
    const resolvers = field('resolvers').value
      .split(',')
      .filter(i => i)
      .map(i => i.trim())
    props.resolvers = resolvers
  }

  if (isHvm && props.vcpus && !props.cpu_cap) {
    props.cpu_cap = props.vcpus * 100
  }

  if (props.user_script) {
    if (!props.customer_metadata) {
      props.customer_metadata = {}
    }
    props.customer_metadata['user-script'] = props.user_script
  }
  delete props.user_script

  if (props.root_authorized_keys) {
    if (!props.customer_metadata) {
      props.customer_metadata = {}
    }

    props.customer_metadata.root_authorized_keys = props.root_authorized_keys

    if (!isHvm) {
      if (!props.internal_metadata) {
        props.internal_metadata = {}
      }
      props.internal_metadata['operator-script'] = `#!/usr/bin/bash
if ! [[ -d /root/.ssh ]]; then
  mkdir -p /root/.ssh
  chmod 0700 /root/.ssh
fi
/usr/sbin/mdata-get root_authorized_keys > /root/.ssh/authorized_keys
/usr/sbin/mdata-delete operator-script`
    }
  }
  delete props.root_authorized_keys

  if (props.cloudinit_data) {
    if (!props.customer_metadata) {
      props.customer_metadata = {}
    }
    props.customer_metadata['cloud-init:user-data'] = props.cloudinit_data
  }
  delete props.cloudinit_data

  if (props.root_pw) {
    props.internal_metadata = props.internal_metadata || {}
    props.internal_metadata.root_pw = props.root_pw
    delete props.root_pw
  }

  if (props.alias) {
    props.hostname = props.alias
  }

  const additionalText = editors.additional.state.doc.toString()
  const additional = additionalText.trim() ? JSON.parse(additionalText) : {}
  const final = mergeProperties(props, additional, root.querySelector('#merge').value)

  if (!Object.prototype.hasOwnProperty.call(final, 'uuid')) {
    state.generatedUuid = state.generatedUuid || uuidv4()
    final.uuid = state.generatedUuid
  }

  const payload = JSON.stringify(final, null, 2)
  if (payload !== editors.final.state.doc.toString()) {
    editors.final.dispatch({
      changes: {
        from: 0,
        to: editors.final.state.doc.length,
        insert: payload
      }
    })
  }
  return payload
}

function currentState () {
  const root = document.querySelector(rootSelector)
  return root && provisioningStates.get(root)
}

function getPayload (state) {
  if (!state || !state.root.isConnected) return null
  try {
    return assemblePayload(state)
  } catch {
    invalidate(state)
    window.alert('Failed assembling provisioning properties. Check Additional Properties JSON.')
    return null
  }
}

window.updateEditors = () => getPayload(currentState()) !== null
window.getFinalEditor = () => getPayload(currentState())
window.finalPropertiesChanged = () => {
  const state = currentState()
  if (state) invalidate(state)
}

function toggleCreateButton (state, validPayload) {
  const button = state.root.querySelector('#create-button')
  button.disabled = !validPayload
  button.classList.toggle('btn-disabled', !validPayload)
  button.title = validPayload ? '' : 'Properties not yet successfully validated.'
}

function clearValidation (state) {
  state.validatedPayload = null
  state.response = null
  const active = state.activeValidation
  state.activeValidation = null
  toggleCreateButton(state, false)
  state.root.querySelector('#validate-results').replaceChildren()
  if (active) active.xhr.abort()
}

function invalidate (state) {
  state.revision++
  clearValidation(state)
}

function showTab (state, selected) {
  for (const name of ['guided', 'additional', 'final']) {
    state.root.querySelector(`#${name}-tab`).classList.toggle('hidden', name !== selected)
    const button = state.root.querySelector(`#${name}-button`)
    button.classList.toggle('active-editor-tab', name === selected)
    button.classList.toggle('inactive-editor-tab', name !== selected)
  }
}

function synchronizeVisibility (state) {
  const image = state.root.querySelector('#provision [name=image_uuid]')
  const brand = state.root.querySelector('#provision [name=brand]')
  const available = !!(image?.value && brand?.value)
  for (const id of ['additional-button', 'final-button', 'action-buttons']) {
    state.root.querySelector(`#${id}`).classList.toggle('hidden', !available)
  }
  if (!available) showTab(state, 'guided')
}

function payloadAction (event) {
  const button = event.detail.elt || event.target
  if (!button.matches?.('#validate-button, #create-button')) return null
  const root = button.closest(rootSelector)
  if (!root) return null
  const state = provisioningStates.get(root)
  return { button, state }
}

// Payload requests share one assembly and validation gate, never inline hooks.
document.body.addEventListener('htmx:configRequest', event => {
  const action = payloadAction(event)
  if (!action) return
  const { button, state } = action
  const payload = getPayload(state)
  if (payload === null) {
    event.preventDefault()
    return
  }
  if (button.id === 'create-button') {
    if (payload !== state.validatedPayload) {
      event.preventDefault()
      invalidate(state)
      return
    }
  } else {
    clearValidation(state)
  }
  event.detail.parameters.payload = payload
})

document.body.addEventListener('htmx:beforeRequest', event => {
  const action = payloadAction(event)
  if (!action?.state || action.button.id !== 'validate-button') return
  const { button, state } = action
  const record = {
    xhr: event.detail.xhr,
    revision: state.revision,
    payload: event.detail.requestConfig.parameters.payload
  }
  state.activeValidation = record

  const ownsResponse = () => state.root.isConnected &&
    provisioningStates.get(state.root) === state &&
    state.activeValidation === record && state.revision === record.revision

  // These listeners stay with the requesting button even after root removal.
  // beforeSwap is too late: HTMX processes HX-Trigger before it.
  const beforeOnLoad = event => {
    if (event.detail.xhr !== record.xhr) return
    if (!ownsResponse()) {
      event.preventDefault()
      return
    }
    state.response = record
  }
  const validationResult = event => {
    if (!ownsResponse() || state.response !== record) return
    const valid = event.detail.valid === true
    state.validatedPayload = valid ? record.payload : null
    toggleCreateButton(state, valid)
  }
  const afterRequest = event => {
    if (event.detail.xhr !== record.xhr) return
    if (state.activeValidation === record) state.activeValidation = null
    if (state.response === record) state.response = null
    button.removeEventListener('htmx:beforeOnLoad', beforeOnLoad)
    button.removeEventListener('validationResult', validationResult)
    button.removeEventListener('htmx:afterRequest', afterRequest)
  }
  button.addEventListener('htmx:beforeOnLoad', beforeOnLoad)
  button.addEventListener('validationResult', validationResult)
  button.addEventListener('htmx:afterRequest', afterRequest)
})

document.body.addEventListener('htmx:afterRequest', event => {
  const action = payloadAction(event)
  if (action?.state && action.button.id === 'create-button') {
    toggleCreateButton(action.state, action.state.validatedPayload !== null)
  }
})

export const setupProvisioningForm = () => {
  const root = document.querySelector(rootSelector)
  if (!root) return
  const form = root.querySelector('form#provision')
  let state = provisioningStates.get(root)
  if (state) {
    if (state.form !== form) {
      state.form = form
      invalidate(state)
      synchronizeVisibility(state)
    }
    return
  }

  state = {
    root,
    form,
    revision: 0,
    generatedUuid: null,
    activeValidation: null,
    response: null,
    validatedPayload: null,
    editors: {},
    listeners: new AbortController()
  }
  provisioningStates.set(root, state)

  for (const name of ['additional', 'final']) {
    const extensions = [
      basicSetup,
      json(),
      oneDark,
      EditorView.updateListener.of(({ docChanged }) => {
        if (docChanged) invalidate(state)
      })
    ]
    if (name === 'final') extensions.push(EditorState.readOnly.of(true))
    state.editors[name] = new EditorView({
      doc: '{}',
      extensions,
      parent: root.querySelector(`#${name}-tab .editor-wrapper`)
    })
    window.editors[name] = state.editors[name]
  }

  const options = { signal: state.listeners.signal }
  const guidedChanged = event => {
    if (event.target.closest('form#provision') || event.target.id === 'merge') {
      invalidate(state)
      synchronizeVisibility(state)
    }
  }
  root.addEventListener('input', guidedChanged, options)
  root.addEventListener('change', guidedChanged, options)
  root.addEventListener('submit', event => {
    if (event.target.matches('form#provision')) event.preventDefault()
  }, options)
  root.addEventListener('click', event => {
    const button = event.target.closest('#guided-button, #additional-button, #final-button')
    if (!button) return
    event.preventDefault()
    if (getPayload(state) === null) return
    const name = button.id.replace('-button', '')
    showTab(state, name)
    if (name === 'final') root.querySelector('#validate-button').click()
  }, options)

  toggleCreateButton(state, false)
  synchronizeVisibility(state)
}

export const cleanupProvisioningForm = element => {
  if (element.nodeType !== window.Node.ELEMENT_NODE) return
  const roots = []
  if (element.matches?.(rootSelector)) roots.push(element)
  roots.push(...element.querySelectorAll(rootSelector))
  for (const root of roots) {
    const state = provisioningStates.get(root)
    if (!state) continue
    invalidate(state)
    state.listeners.abort()
    for (const [name, editor] of Object.entries(state.editors)) {
      editor.destroy()
      if (window.editors[name] === editor) delete window.editors[name]
    }
    provisioningStates.delete(root)
  }

  // Replacing only the guided form must keep the sibling editors alive.
  const root = element.closest?.(rootSelector)
  const state = root && provisioningStates.get(root)
  if (state && (element === state.form || element.contains(state.form))) {
    invalidate(state)
  }
}
