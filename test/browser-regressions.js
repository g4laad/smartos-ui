/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * FIXTURE ONLY. Load in the authenticated, isolated localhost mock UI, then:
 *   await window.runSmartosUiRegressions()
 * Start with DEV_FIXTURE_DIR="$(node test/browser-fixture.cjs)" make devrun.
 * The helper copies mocks/data privately, seeds only test images and supplies
 * controlled local inventory/command failures without changing repository data.
 *
 * The iframe loads the real application, including its bundled HTMX and
 * CodeMirror. No application state or successful response DOM is fabricated.
 * Only the fixed VM below may be created/deleted; pre-existing VMs are untouched.
 * The full native metadata case adds an explicitly labelled password input:
 * the normal native image UI does not expose that input.
 * The phase-six fixture also starts with no VMs, returns an empty local
 * available-image inventory, and makes vmadm create fail only when
 * customer_metadata['ui-regression-force-create-failure'] === true.
 * The normal mock commands and real HTTP responses remain otherwise intact.
 */
(() => {
  'use strict'

  const NATIVE_IMAGE = '00000000-0000-0000-0000-000000000101'
  const ZVOL_IMAGE = '00000000-0000-0000-0000-000000000102'
  const OWNED_VM = '00000000-0000-0000-0000-000000000201'
  const UNKNOWN_IMAGE = '00000000-0000-0000-0000-000000000199'
  const OWNED_ALIAS = 'ui-regression-browser-owned-201'
  let running = false

  window.runSmartosUiRegressions = async () => {
    if (!['localhost', '127.0.0.1'].includes(window.location.hostname)) {
      throw new Error('FIXTURE ONLY: browser regressions require localhost or 127.0.0.1')
    }
    if (running) throw new Error('Browser regressions are already running')
    running = true

    const checks = []
    const requests = []
    const violations = []
    const fixture = document.createElement('section')
    fixture.dataset.smartosUiRegressionFixture = ''
    const label = document.createElement('h2')
    label.textContent = 'FIXTURE ONLY — isolated localhost mock UI browser regressions'
    const frame = document.createElement('iframe')
    frame.title = 'FIXTURE ONLY — real SmartOS UI regression surface'
    frame.style.cssText = 'display:block;width:100%;height:900px;border:2px solid #d97706'
    fixture.append(label, frame)
    document.body.append(fixture)

    let win
    let doc
    let observer
    let createSent = false
    let ownedAbsent = false
    let failure
    let listFixture

    const assert = (condition, message) => {
      if (!condition) throw new Error(message)
    }
    const pass = message => {
      checks.push(message)
      console.info(`[SmartOS UI fixture PASS] ${message}`)
    }
    const pause = ms => new Promise(resolve => setTimeout(resolve, ms))
    const until = async (predicate, description, timeout = 12000) => {
      const deadline = performance.now() + timeout
      while (true) {
        if (violations.length) throw violations[0]
        if (predicate()) return
        if (performance.now() >= deadline) throw new Error(`Timed out: ${description}`)
        await pause(20)
      }
    }
    const $ = selector => {
      const element = doc.querySelector(selector)
      assert(element, `Missing real UI control: ${selector}`)
      return element
    }
    const root = () => $('#content[data-provision-root]')
    const editorText = name => {
      const view = win.editors && win.editors[name]
      assert(view && !view.destroyed, `Missing live CodeMirror editor: ${name}`)
      return view.state.doc.toString()
    }
    const editAdditional = value => {
      const view = win.editors.additional
      const text = typeof value === 'string' ? value : JSON.stringify(value, null, 2)
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } })
    }
    const input = (selector, value, change = false) => {
      const element = $(selector)
      element.focus()
      element.value = value
      element.dispatchEvent(new win.Event('input', { bubbles: true }))
      if (change) element.dispatchEvent(new win.Event('change', { bubbles: true }))
      return element
    }
    const click = selector => {
      const element = $(selector)
      assert(!element.disabled, `Real UI control is disabled: ${selector}`)
      element.focus()
      element.click()
    }
    const payloadOf = request => {
      const payload = new URLSearchParams(request.body).get('payload')
      assert(payload !== null, 'Actual request has no serialized payload')
      return payload
    }
    const isPost = path => request => request.method === 'POST' && request.path === path
    const newRequest = async (start, predicate, description) => {
      await until(() => requests.slice(start).some(predicate), description)
      return requests.slice(start).find(predicate)
    }
    const processed = async request => {
      await until(() => request.processed || request.aborted, `actual response processing: ${request.path}`)
      assert(!request.aborted, `Unexpected aborted request: ${request.path}`)
      assert(request.status === 200, `Actual ${request.path} returned ${request.status}`)
      assert(!request.error, `Actual response handler failed: ${request.path}`)
    }
    const noStore = request => {
      assert(/\bno-store\b/i.test(request.cacheControl || ''), `${request.path} response is missing no-store`)
    }
    const settledSince = (network, index, path) => network.settlements.slice(index).some(detail =>
      detail.pathInfo && detail.pathInfo.requestPath === path)
    const unrelatedSettlements = targetDocument => {
      const target = targetDocument.querySelector('#notifications')
      const targetWindow = targetDocument.defaultView
      for (let index = 0; index < 3; index++) {
        target.dispatchEvent(new targetWindow.CustomEvent('htmx:afterSettle', {
          bubbles: true,
          detail: {
            elt: target,
            target,
            pathInfo: { requestPath: '/fixture-only/unrelated-settlement' },
            fixtureOnly: 'unrelated settlement lifecycle event; no server delivery claim'
          }
        }))
      }
    }
    const focusLink = (element, expectedPath) => {
      const owner = element.ownerDocument
      assert(element instanceof owner.defaultView.HTMLAnchorElement && element.tabIndex >= 0,
        `Navigation control is not a keyboard-focusable native link: ${expectedPath}`)
      assert(new URL(element.href).pathname === expectedPath, `Native link has the wrong no-JavaScript destination: ${expectedPath}`)
      element.focus()
      assert(owner.activeElement === element, `Native navigation link cannot receive keyboard focus: ${expectedPath}`)
    }
    const captureBackground = () => [...doc.body.children]
      .filter(element => element.id !== 'modal' && !element.contains($('#modal')))
      .map(element => ({ element, inert: element.getAttribute('inert') }))
    const restoredBackground = snapshot => {
      for (const { element, inert } of snapshot) {
        assert(element.getAttribute('inert') === inert, 'Closing a dialog failed to restore prior background inert state')
      }
    }
    const exerciseModal = async (subject, opener, background) => {
      const originalWidth = frame.style.width
      frame.style.width = '375px'
      try {
        await until(() => {
          const dialog = doc.querySelector('#modal [role="dialog"]')
          return dialog && dialog.contains(doc.activeElement) && $('#modal-title').textContent.includes(subject)
        }, 'real dialog focus after the actual command response')
        const dialog = $('#modal [role="dialog"]')
        assert(win.innerWidth <= 375, 'Narrow dialog fixture did not establish a mobile-width viewport')
        assert(dialog.getAttribute('aria-modal') === 'true' && dialog.getAttribute('aria-labelledby') === 'modal-title',
          'Real dialog is missing its accessible modal name/state')
        const close = dialog.querySelector('button[aria-label="Close dialog"]')
        assert(close, 'Real dialog has no accessible Close control')
        const bounds = close.getBoundingClientRect()
        assert(bounds.width > 0 && bounds.height > 0 && bounds.left >= 0 && bounds.right <= win.innerWidth &&
          bounds.top >= 0 && bounds.bottom <= win.innerHeight && win.getComputedStyle(close).visibility !== 'hidden',
        'Real dialog Close control is not visible inside the narrow viewport')
        for (const { element } of background) {
          assert(element.inert, 'A real dialog left background navigation/content interactive')
        }
        for (let ancestor = dialog; ancestor; ancestor = ancestor.parentElement) {
          assert(!ancestor.inert, 'The modal or one of its own ancestors was made inert')
        }
        const tabbable = [...dialog.querySelectorAll('a[href],button,input,select,textarea,[tabindex]')]
          .filter(element => !element.disabled && element.tabIndex >= 0 && element.getClientRects().length &&
            win.getComputedStyle(element).visibility !== 'hidden')
        assert(tabbable.length, 'Real dialog has no focusable control')
        const first = tabbable[0]
        const last = tabbable[tabbable.length - 1]
        last.focus()
        const forward = new win.KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })
        last.dispatchEvent(forward)
        assert(forward.defaultPrevented && doc.activeElement === first, 'Dialog Tab handler did not contain forward focus')
        first.focus()
        const backward = new win.KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true })
        first.dispatchEvent(backward)
        assert(backward.defaultPrevented && doc.activeElement === last, 'Dialog Shift+Tab handler did not contain backward focus')
        doc.activeElement.dispatchEvent(new win.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
        await until(() => !doc.querySelector('#modal [role="dialog"]') && doc.activeElement === opener,
          'Escape closes the real dialog and restores its connected opener')
        restoredBackground(background)
        pass(`${subject}: narrow real dialog Close visibility, focus containment, Escape and opener restoration`)
      } finally {
        frame.style.width = originalWidth
      }
    }

    // Observe real network traffic. Delays retain HTMX's actual xhr.onload
    // callback and original native event, after the server response has arrived.
    // No status, body, headers, XHR identity or validation event is substituted.
    const observeNetwork = target => {
      const prototype = target.XMLHttpRequest.prototype
      const nativeOpen = prototype.open
      const nativeSend = prototype.send
      const nativeFetch = target.fetch
      const nativeAlert = target.alert
      const details = new WeakMap()
      const active = new Set()
      const gates = []
      const alerts = []
      const document = target.document
      const settlements = []
      const ownedRecords = []
      const guard = request => {
        const url = new URL(request.url, target.location.href)
        assert(url.origin === target.location.origin, 'Fixture blocked a cross-origin request')
        request.path = url.pathname
        assert(![...url.searchParams.keys()].some(key => /root_pw|authorized_keys|user_script|cloudinit_data/i.test(key)),
          'Provisioning secret-bearing field entered an actual request URL')
        if (['GET', 'HEAD'].includes(request.method)) return
        if (request.method === 'POST' && ['/provision/form', '/provision/validate'].includes(request.path)) return
        if (request.method === 'POST' && request.path === '/provision') {
          const payload = JSON.parse(payloadOf(request))
          assert(ownedAbsent && payload.uuid === OWNED_VM && payload.alias === OWNED_ALIAS,
            'Fixture blocked creation outside its preflighted fixed VM')
          const images = [payload.image_uuid, ...(payload.disks || []).map(disk => disk.image_uuid)].filter(Boolean)
          assert(images.length && images.every(uuid => [NATIVE_IMAGE, ZVOL_IMAGE].includes(uuid)),
            'Fixture blocked creation from a nonfixture image')
          createSent = true
          return
        }
        if (createSent && request.path === `/instances/${OWNED_VM}` && request.method === 'DELETE') return
        throw new Error(`Fixture blocked an unowned mutation: ${request.method} ${request.path}`)
      }
      const captureHeaders = (record, response) => {
        record.status = response.status
        const header = response.getResponseHeader
          ? name => response.getResponseHeader(name)
          : name => response.headers.get(name)
        record.cacheControl = header('Cache-Control')
        record.pushUrl = header('HX-Push-Url')
        record.trigger = header('HX-Trigger')
      }
      prototype.open = function (method, url, ...rest) {
        const record = { method: String(method).toUpperCase(), url: new URL(url, target.location.href).href }
        details.set(this, record)
        return nativeOpen.call(this, method, url, ...rest)
      }
      prototype.send = function (body) {
        const xhr = this
        const record = details.get(xhr)
        record.body = body == null ? '' : String(body)
        try {
          guard(record)
        } catch (error) {
          violations.push(error)
          throw error
        }
        requests.push(record)
        ownedRecords.push(record)
        active.add(xhr)
        const gate = gates.find(candidate => !candidate.record && candidate.predicate(record))
        if (gate) gate.record = record
        const originalLoad = xhr.onload
        const load = event => {
          captureHeaders(record, xhr)
          const deliver = () => {
            record.held = false
            try {
              if (originalLoad) originalLoad.call(xhr, event)
            } catch (error) {
              record.error = error
              violations.push(error)
            } finally {
              record.processed = true
              active.delete(xhr)
            }
          }
          if (gate && !gate.released) {
            record.held = true
            gate.deliver = deliver
          } else deliver()
        }
        const abort = () => {
          record.aborted = true
          active.delete(xhr)
        }
        const error = () => {
          record.error = new Error(`Native XHR failed: ${record.path}`)
          violations.push(record.error)
          active.delete(xhr)
        }
        record.restore = () => {
          xhr.onload = originalLoad
          xhr.removeEventListener('abort', abort)
          xhr.removeEventListener('error', error)
          xhr.removeEventListener('timeout', error)
        }
        xhr.onload = load
        xhr.addEventListener('abort', abort, { once: true })
        xhr.addEventListener('error', error, { once: true })
        xhr.addEventListener('timeout', error, { once: true })
        return nativeSend.call(xhr, body)
      }
      target.fetch = async function (resource, options) {
        const record = {
          method: String((options && options.method) || resource.method || 'GET').toUpperCase(),
          url: new URL(typeof resource === 'string' || resource instanceof target.URL ? resource : resource.url, target.location.href).href,
          body: (options && options.body) || '',
          transport: 'fetch'
        }
        guard(record)
        requests.push(record)
        ownedRecords.push(record)
        const response = await nativeFetch.call(this, resource, options)
        captureHeaders(record, response)
        record.processed = true
        return response
      }
      // Malformed editor input must not leave the runner blocked on an alert.
      // This fixture captures error dialogs only; it never manufactures success.
      target.alert = message => alerts.push(String(message))
      const settle = event => settlements.push(event.detail)
      document.addEventListener('htmx:afterSettle', settle)
      const confirmOwnedDeletion = event => {
        const element = event.detail.elt
        if (element && element.getAttribute('data-hx-delete') === `/instances/${OWNED_VM}` && createSent) {
          event.preventDefault()
          event.detail.issueRequest(true)
        }
      }
      document.addEventListener('htmx:confirm', confirmOwnedDeletion)
      return {
        settlements,
        hold (predicate) {
          const gate = { predicate, released: false }
          gates.push(gate)
          return {
            get record () { return gate.record },
            async arrived () {
              await until(() => gate.record && gate.record.held, 'delayed actual native XHR load')
              assert(gate.record.status === 200, 'Delayed validation response was not HTTP 200')
              assert(JSON.parse(gate.record.trigger).validationResult.valid === true,
                'Delayed response was not an actual server validation success')
            },
            release () {
              gate.released = true
              if (gate.deliver) {
                const deliver = gate.deliver
                gate.deliver = null
                deliver()
              }
            }
          }
        },
        cleanup () {
          for (const gate of gates) {
            gate.released = true
            if (gate.deliver) gate.deliver()
          }
          for (const xhr of active) xhr.abort()
          for (const request of ownedRecords) {
            if (request.restore) {
              request.restore()
              delete request.restore
            }
          }
          prototype.open = nativeOpen
          prototype.send = nativeSend
          target.fetch = nativeFetch
          target.alert = nativeAlert
          document.removeEventListener('htmx:afterSettle', settle)
          document.removeEventListener('htmx:confirm', confirmOwnedDeletion)
        }
      }
    }

    const load = async path => {
      if (observer) observer.cleanup()
      observer = null
      const loaded = new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error(`Timed out loading real fixture page: ${path}`)), 12000)
        frame.addEventListener('load', () => { clearTimeout(timer); resolve() }, { once: true })
      })
      frame.src = new URL(path, window.location.origin).href
      await loaded
      win = frame.contentWindow
      doc = frame.contentDocument
      assert(win.location.origin === window.location.origin, 'Fixture iframe left the local UI origin')
      assert(!doc.querySelector('input[name=password]'), 'Fixture session is not authenticated; log in with the local mock first')
      await until(() => doc.querySelector('#content[data-provision-root]') && win.editors && win.editors.additional && win.editors.final,
        'real provisioning initialization')
      observer = observeNetwork(win)
    }
    const visibleActions = expected => {
      for (const selector of ['#additional-button', '#final-button', '#action-buttons']) {
        const element = $(selector)
        const visible = !element.hidden && win.getComputedStyle(element).display !== 'none'
        assert(visible === expected, `${selector} visibility does not match recognized image selection`)
      }
    }
    const assemble = () => {
      click('#additional-button')
      return JSON.parse(editorText('final'))
    }
    const refresh = async (selector, first, latest = first) => {
      if (win.getComputedStyle($('#guided-tab')).display === 'none') click('#guided-button')
      const form = $('#provision')
      const previousEditors = { ...win.editors }
      const before = requests.length
      const beforeSettle = observer.settlements.length
      const element = $(selector)
      assert(element.getAttribute('data-hx-post') === '/provision/form', `${selector} does not POST form refreshes`)
      assert(element.getAttribute('data-hx-sync') === '#provision:replace', `${selector} does not replace stale refreshes`)
      input(selector, first, true)
      if (first !== latest) input(selector, latest, true)
      await until(() => {
        const current = doc.querySelector('#provision')
        const control = doc.querySelector(selector)
        const posted = requests.slice(before).filter(isPost('/provision/form'))
        return current && current !== form && control && control.value === latest &&
          posted.length && posted[posted.length - 1].processed &&
          observer.settlements.slice(beforeSettle).some(detail => detail.pathInfo && detail.pathInfo.requestPath === '/provision/form')
      }, `latest actual form refresh for ${selector}`)
      const posted = requests.slice(before).filter(isPost('/provision/form'))
      assert(posted.length === (first === latest ? 1 : 2), `${selector} did not send the expected real POST requests`)
      const last = posted[posted.length - 1]
      noStore(last)
      assert(!last.pushUrl, 'POST form refresh returned HX-Push-Url')
      assert(new URL(last.url).search === '', 'Form refresh placed values in the URL')
      assert(win.editors.additional === previousEditors.additional && win.editors.final === previousEditors.final,
        'Guided form replacement recreated editors outside the form')
      assert($('#additional-tab .editor-wrapper').querySelectorAll('.cm-editor').length === 1 &&
        $('#final-tab .editor-wrapper').querySelectorAll('.cm-editor').length === 1, 'Guided form replacement duplicated editors')
      if (first !== latest) assert(posted[0].aborted, `${selector} did not abort its superseded XHR`)
      return last
    }
    const validate = async () => {
      const before = requests.length
      click('#validate-button')
      const request = await newRequest(before, isPost('/provision/validate'), 'actual validation POST')
      await processed(request)
      noStore(request)
      assert(JSON.parse(request.trigger).validationResult.valid === true, 'Actual server rejected the fixture payload')
      await until(() => !$('#create-button').disabled && doc.querySelector('#validate-results .validation'), 'owned validation success')
      return request
    }
    const navigateInstances = async () => {
      const old = $('#content')
      const beforeSettle = observer.settlements.length
      click('#navigation a[href="/instances"]')
      await until(() => doc.querySelector('#content') !== old && doc.querySelector('#navigation a[href="/instances"].active-sidebar-nav') &&
        observer.settlements.slice(beforeSettle).some(detail => detail.pathInfo && detail.pathInfo.requestPath === '/instances'),
      'actual instance navigation and HTMX settlement')
    }
    const listHtml = async () => {
      const response = await win.fetch('/instances', { cache: 'no-store' })
      assert(response.ok, 'Cannot read real fixture instance list')
      return response.text()
    }
    const cleanupOwnedVm = async () => {
      if (!createSent) return
      const html = await listHtml()
      if (html.includes(OWNED_VM)) {
        assert(html.includes(OWNED_ALIAS), 'Owned UUID no longer has the acceptance-owned alias; refusing cleanup')
        const response = await win.fetch(`/instances/${OWNED_VM}`, { method: 'DELETE' })
        const text = await response.text()
        assert(response.ok && text.includes('successfully deleted'), 'Acceptance-owned VM cleanup failed')
      }
      assert(!(await listHtml()).includes(OWNED_VM), 'Acceptance-owned VM remains after cleanup')
      createSent = false
    }

    // Keep an independently loaded real list page alive while the other iframe
    // creates/deletes the owned VM. Its own seven-second HTMX timer drives every
    // assertion: no manual poll events or replacement inventory are supplied.
    const openListFixture = async () => {
      const heading = document.createElement('h3')
      heading.textContent = 'FIXTURE ONLY — real stable instance poller, empty → owned VM → empty'
      const surface = document.createElement('iframe')
      surface.title = 'FIXTURE ONLY — live instance polling and filter focus'
      surface.style.cssText = frame.style.cssText
      fixture.append(heading, surface)
      const loaded = new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('Timed out loading real polling fixture')), 12000)
        surface.addEventListener('load', () => { clearTimeout(timer); resolve() }, { once: true })
      })
      surface.src = new URL('/instances', window.location.origin).href
      await loaded
      const listWindow = surface.contentWindow
      const listDocument = surface.contentDocument
      await until(() => listDocument.querySelector('#instance-list') && listDocument.querySelector('#filter-instances') &&
        listDocument.querySelector('#instance-summary'), 'real empty-list polling/filter/summary hosts')
      const network = observeNetwork(listWindow)
      listFixture = { cleanup: () => network.cleanup() }
      const poller = listDocument.querySelector('#instance-list')
      const filter = listDocument.querySelector('#filter-instances')
      assert(listDocument.querySelector('label[for="filter-instances"]'), 'Instance filter has no explicit label')
      assert(poller.getAttribute('data-hx-trigger') === 'every 7s', 'Empty list did not retain the real seven-second poller')
      const links = () => [...listDocument.querySelectorAll('#provisioned-instances a[href^="/instances/"]')]
      assert(links().length === 0, 'Literal zero→one→zero case requires an empty VM fixture; existing VMs will not be modified')
      const resources = () => {
        const summary = listDocument.querySelector('#instance-summary')
        return ['Virtual Machines', 'Provisioned CPU', 'Provisioned Memory', 'Provisioned Storage'].map(name => {
          const caption = [...summary.querySelectorAll('p')].find(element => element.textContent.trim() === name)
          assert(caption && caption.nextElementSibling, `Missing real resource summary: ${name}`)
          const number = caption.nextElementSibling.textContent.match(/[0-9]+(?:\.[0-9]+)?/)
          assert(number, `Resource summary has no numeric allocation: ${name}`)
          return Number(number[0])
        })
      }
      const setFilter = value => {
        filter.focus()
        filter.value = value
        filter.dispatchEvent(new listWindow.Event('input', { bubbles: true }))
        filter.dispatchEvent(new listWindow.KeyboardEvent('keyup', { key: 'e', bubbles: true }))
      }
      let expectedFilter = 'no-match-for-owned-fixture'
      setFilter(expectedFilter)
      return {
        surface,
        network,
        async poll (expectedResources) {
          const before = requests.length
          const beforeSettle = network.settlements.length
          filter.focus()
          await until(() => requests.slice(before).some(request => request.transport !== 'fetch' && request.method === 'GET' &&
            request.path === '/instances' && new URL(request.url).searchParams.get('reload') === 'true' && request.processed) &&
            settledSince(network, beforeSettle, '/instances?reload=true') &&
            links().length === expectedResources[0] && JSON.stringify(resources()) === JSON.stringify(expectedResources),
          `actual seven-second poll reaches allocations ${expectedResources.join('/')}`, 14000)
          assert(listDocument.querySelector('#instance-list') === poller && poller.isConnected,
            'Polling replaced or detached its stable timer host')
          assert(listDocument.querySelector('#filter-instances') === filter && filter.value === expectedFilter &&
            listDocument.activeElement === filter, 'Actual polling replaced the filter or lost its text/focus')
          for (const id of ['instance-list', 'instance-summary', 'filter-instances', 'provisioned-instances']) {
            assert(listDocument.querySelectorAll(`[id="${id}"]`).length === 1, `Polling duplicated the real ${id} ID`)
          }
          if (expectedResources[0] === 1) {
            const link = links()[0]
            assert(new URL(link.href).pathname === `/instances/${OWNED_VM}`, 'Poll introduced an unowned VM')
            const row = link.closest('tr')
            assert(listWindow.getComputedStyle(row).display === 'none', 'Newly polled rows did not reapply the existing nonmatching filter')
            expectedFilter = OWNED_ALIAS
            setFilter(expectedFilter)
            assert(listWindow.getComputedStyle(row).display !== 'none', 'Real filter input did not reveal its matching owned row')
          }
        },
        cleanup () { network.cleanup() }
      }
    }

    const ownedDetails = async () => {
      const before = observer.settlements.length
      const link = $(`#provisioned-instances a[href="/instances/${OWNED_VM}"]`)
      focusLink(link, `/instances/${OWNED_VM}`)
      link.click()
      await until(() => doc.querySelector(`[data-hx-delete="/instances/${OWNED_VM}"]`) &&
        settledSince(observer, before, `/instances/${OWNED_VM}`), 'real alias link and settled instance detail')
    }
    const exerciseViewerAndNavigation = async () => {
      await navigateInstances()
      const create = $('[data-hx-get="/provision"]')
      focusLink(create, '/provision')
      const imageLink = $(`#provisioned-instances a[href="/images/${NATIVE_IMAGE}"]`)
      const aliasLink = $(`#provisioned-instances a[href="/instances/${OWNED_VM}"]`)
      focusLink(aliasLink, `/instances/${OWNED_VM}`)
      focusLink(imageLink, `/images/${NATIVE_IMAGE}`)
      assert(imageLink !== aliasLink, 'Instance alias and image are not separate native links')
      const beforeImage = requests.length
      const beforeImageSettle = observer.settlements.length
      imageLink.click()
      await until(() => settledSince(observer, beforeImageSettle, `/images/${NATIVE_IMAGE}`), 'independent real row image navigation')
      assert(win.location.pathname === `/images/${NATIVE_IMAGE}` &&
        !requests.slice(beforeImage).some(request => request.path === `/instances/${OWNED_VM}`),
      'Image-link activation also triggered its instance row navigation')
      await navigateInstances()
      await ownedDetails()

      // Observe the viewer's real DOM observer lifetime through native API
      // call-throughs. The production WeakMap/editor remains private.
      const prototype = win.MutationObserver.prototype
      const nativeObserve = prototype.observe
      const nativeDisconnect = prototype.disconnect
      const records = new Map()
      prototype.observe = function (target, options) {
        const host = target.nodeType === 1 && target.closest('.json-viewer')
        if (host) {
          const record = records.get(this) || { host, disconnects: 0 }
          record.connected = true
          records.set(this, record)
        }
        return nativeObserve.call(this, target, options)
      }
      prototype.disconnect = function () {
        const record = records.get(this)
        if (record) {
          record.connected = false
          record.disconnects++
        }
        return nativeDisconnect.call(this)
      }
      try {
        const beforeJson = observer.settlements.length
        click(`[data-hx-get="/instances/${OWNED_VM}?json=true"]`)
        await until(() => doc.querySelector('.json-viewer .cm-editor') &&
          settledSince(observer, beforeJson, `/instances/${OWNED_VM}?json=true`), 'real JSON viewer initialization and settlement')
        const host = $('.json-viewer')
        const editor = host.querySelector('.cm-editor')
        const content = editor.querySelector('.cm-content')
        const text = content.textContent
        assert(JSON.parse($('#json-content').value).uuid === OWNED_VM && text.includes(OWNED_ALIAS),
          'JSON viewer did not display the real owned VM data')
        assert(content.getAttribute('aria-readonly') === 'true', 'Real JSON viewer does not expose read-only semantics')
        unrelatedSettlements(doc)
        doc.body.dispatchEvent(new win.CustomEvent('htmx:historyRestore', {
          bubbles: true,
          detail: { fixtureOnly: 'DOM initializer lifecycle seam; no fabricated history state' }
        }))
        assert(host.querySelectorAll('.cm-editor').length === 1 && host.querySelector('.cm-editor') === editor &&
          content.textContent === text, 'Repeated settlement/history lifecycle events duplicated or erased the real viewer')
        const ownedObservers = [...records.values()].filter(record => record.host === host)
        assert(ownedObservers.length && ownedObservers.some(record => record.connected), 'Fixture did not observe the viewer-owned native DOM observer')
        const beforeDisconnect = ownedObservers.reduce((total, record) => total + record.disconnects, 0)
        const beforeProperties = observer.settlements.length
        click(`[data-hx-get="/instances/${OWNED_VM}"]`)
        await until(() => settledSince(observer, beforeProperties, `/instances/${OWNED_VM}`), 'actual navigation away from JSON viewer')
        assert(!host.isConnected && !editor.isConnected && ownedObservers.every(record => !record.connected) &&
          ownedObservers.reduce((total, record) => total + record.disconnects, 0) > beforeDisconnect,
        'Real viewer navigation did not disconnect its owned native DOM observers')
        pass('Real read-only JSON viewer stays singular across lifecycle events and disconnects its DOM observers on navigation')
      } finally {
        prototype.observe = nativeObserve
        prototype.disconnect = nativeDisconnect
      }
      const beforeImages = observer.settlements.length
      click('#navigation a[href="/images"]')
      await until(() => settledSince(observer, beforeImages, '/images'), 'real Installed Images navigation')
      const imageFilter = $('input[type="search"]')
      assert(imageFilter.id && doc.querySelector(`label[for="${imageFilter.id}"]`), 'Installed image filter has no explicit label')
      const available = $('[data-hx-get="/import"]')
      focusLink(available, '/import')
      const beforeAvailable = observer.settlements.length
      available.click()
      await until(() => settledSince(observer, beforeAvailable, '/import') && win.location.pathname === '/import',
        'real Available Images link navigation to controlled empty local inventory')
      pass('Create, Available Images, instance-alias and image links are native-focusable with independent real HTMX destinations')
    }

    const errorAndRemovedOpenerCases = async () => {
      await navigateInstances()
      assert(!(await listHtml()).includes(OWNED_VM), 'Error dialog case requires the owned UUID to be absent')
      const beforeProvision = observer.settlements.length
      click('[data-hx-get="/provision"]')
      await until(() => doc.querySelector('#content[data-provision-root]') &&
        settledSince(observer, beforeProvision, '/provision'), 'real fresh provisioning page for controlled command failure')
      await refresh('#image_uuid', NATIVE_IMAGE)
      input('#alias', OWNED_ALIAS)
      input('#ram', '256')
      input('#cpu_cap', '100')
      input('#quota', '2')
      editAdditional({
        uuid: OWNED_VM,
        customer_metadata: { 'ui-regression-force-create-failure': true }
      })
      await validate()
      const opener = $('#create-button')
      const background = captureBackground()
      const before = requests.length
      click('#create-button')
      const rejected = await newRequest(before, isPost('/provision'), 'actual create rejected by controlled local vmadm fixture')
      await processed(rejected)
      noStore(rejected)
      await until(() => doc.querySelector('#modal-title') && $('#modal-title').textContent.includes('Provision failed') &&
        $('#modal').textContent.includes('Fixture command rejected creation'), 'actual command-failure modal, not a synthetic HTTP success')
      assert(!(await listHtml()).includes(OWNED_VM), 'Controlled failed creation unexpectedly created the owned VM')
      createSent = false
      await exerciseModal('Provision failed', opener, background)
      pass('Actual local command failure after successful validation renders an error dialog without creating a VM')

      // A second creation is permitted only after the actual list proved the
      // same fixed owned UUID absent. Its real dialog navigation removes the
      // opener, exercising focus fallback rather than detached-node focus.
      assert(!(await listHtml()).includes(OWNED_VM), 'Removed-opener case requires the fixed UUID to remain absent')
      editAdditional({ uuid: OWNED_VM, autoboot: false, firewall_enabled: false })
      await validate()
      const removedOpener = $('#create-button')
      const priorBackground = captureBackground()
      const beforeCreated = requests.length
      const beforeCreatedSettle = observer.settlements.length
      click('#create-button')
      const recreated = await newRequest(beforeCreated, isPost('/provision'), 'actual owned creation for modal navigation focus')
      await processed(recreated)
      await until(() => doc.querySelector('#modal-title') && $('#modal-title').textContent.includes('Provision successful') &&
        $('#modal').contains(doc.activeElement) && settledSince(observer, beforeCreatedSettle, '/provision'),
      'settled real success dialog before navigation removes opener')
      const beforeDetails = observer.settlements.length
      click('#modal .btn-instance-details')
      await until(() => !doc.querySelector('#modal [role="dialog"]') &&
        settledSince(observer, beforeDetails, `/instances/${OWNED_VM}`), 'actual modal Instance Details navigation')
      const heading = $('#main h1')
      assert(!removedOpener.isConnected && (doc.activeElement === heading || doc.activeElement === $('#main')),
        'Modal navigation focused its removed opener instead of the new heading/main fallback')
      restoredBackground(priorBackground)
      const beforeDelete = requests.length
      click(`[data-hx-delete="/instances/${OWNED_VM}"]`)
      const deleted = await newRequest(beforeDelete,
        request => request.method === 'DELETE' && request.path === `/instances/${OWNED_VM}`, 'actual second owned-VM cleanup')
      await processed(deleted)
      await until(() => !(doc.querySelector(`[data-hx-delete="/instances/${OWNED_VM}"]`)), 'real post-deletion navigation')
      assert(!(await listHtml()).includes(OWNED_VM), 'Removed-opener case left its acceptance-owned VM behind')
      createSent = false
      pass('Actual dialog navigation removes its opener, restores background state and focuses new content; second owned VM is removed')
    }

    const hvmDiskDisplayCase = async () => {
      assert(!(await listHtml()).includes(OWNED_VM), 'HVM display case requires the owned UUID to be absent')
      await load(`/provision?image_uuid=${ZVOL_IMAGE}`)
      input('#alias', OWNED_ALIAS)
      input('#ram', '1024')
      input('#vcpus', '2', true)
      input('#primary_disk_size', '60')
      input('#merge', 'replace', true)
      editAdditional({
        uuid: OWNED_VM,
        disks: [
          { image_uuid: ZVOL_IMAGE, boot: false, model: 'virtio', size: 40960 },
          { image_uuid: ZVOL_IMAGE, boot: true, model: 'virtio', size: 20480 }
        ]
      })
      await validate()
      const beforeCreate = requests.length
      const beforeCreateSettle = observer.settlements.length
      click('#create-button')
      const created = await newRequest(beforeCreate, isPost('/provision'), 'actual owned HVM creation')
      await processed(created)
      await until(() => doc.querySelector('#modal-title') && $('#modal-title').textContent.includes('Provision successful') &&
        settledSince(observer, beforeCreateSettle, '/provision'), 'actual owned HVM success dialog')
      const beforeDetails = observer.settlements.length
      click('#modal .btn-instance-details')
      await until(() => doc.querySelector('#disk_1_size') &&
        settledSince(observer, beforeDetails, `/instances/${OWNED_VM}`), 'actual HVM disk details')
      for (const [index, size, boot] of [[1, '40960', false], [2, '20480', true]]) {
        assert($(`#disk_${index}_size`).value === size && $(`#disk_${index}_image_size`).value === '10240',
          `Disk ${index} did not distinguish configured capacity from source-image size`)
        const checkbox = $(`#disk_${index}_boot`)
        assert(checkbox.checked === boot && checkbox.disabled &&
          doc.querySelectorAll(`#disk_${index}_boot`).length === 1,
        `Disk ${index} did not expose its explicit boot value through a unique read-only control`)
      }
      const beforeDelete = requests.length
      click(`[data-hx-delete="/instances/${OWNED_VM}"]`)
      const deleted = await newRequest(beforeDelete,
        request => request.method === 'DELETE' && request.path === `/instances/${OWNED_VM}`, 'actual HVM cleanup')
      await processed(deleted)
      await until(() => !doc.querySelector(`[data-hx-delete="/instances/${OWNED_VM}"]`), 'real HVM post-deletion navigation')
      assert(!(await listHtml()).includes(OWNED_VM), 'HVM display case left its owned VM behind')
      createSent = false
      pass('Actual HVM details distinguish configured disk capacity, source-image size and false/true boot flags through unique controls; owned VM is removed')
    }

    try {
      await load(`/provision?image_uuid=${ZVOL_IMAGE}`)
      const provisionUrl = win.location.href
      const renderResponse = await win.fetch('/provision', { cache: 'no-store' })
      assert(renderResponse.ok, 'Queryless provisioning GET failed')
      noStore(requests[requests.length - 1])
      assert($('#image_uuid').value === ZVOL_IMAGE && $('#brand'), 'Direct recognized-image URL was not preselected')
      visibleActions(true)
      assert(root().getAttribute('data-hx-history') === 'false', 'Provisioning permits HTMX history snapshots')
      const initialHtml = await listHtml()
      assert(!initialHtml.includes(OWNED_VM), 'Fixed acceptance VM already exists; refusing to mutate it')
      ownedAbsent = true
      assert([...$('#image_uuid').options].some(option => option.value === NATIVE_IMAGE), 'Native fixture image is missing')
      pass('Direct recognized-image URL exposes actions; history snapshots are disabled; fixed VM is absent')

      const secrets = {
        root_pw: 'fixture-password-only-&-not-a-real-secret',
        root_authorized_keys: 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureOnly browser-fixture',
        user_script: '#!/bin/sh\necho fixture-script-only',
        cloudinit_data: '#cloud-config\nwrite_files: []\n'
      }
      input('#alias', OWNED_ALIAS)
      for (const [name, value] of Object.entries(secrets)) input(`[name="${name}"]`, value)
      editAdditional({ fixture_marker: 'additional contents survive guided swaps' })
      const initialPayload = assemble()
      const generatedUuid = initialPayload.uuid
      assert(/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(generatedUuid), 'Assembly did not generate a UUID')
      const checkSecrets = request => {
        const body = new URLSearchParams(request.body)
        for (const [name, value] of Object.entries(secrets)) {
          assert(body.get(name) === value, `${name} was not retained in the actual POST body`)
          assert($(`[name="${name}"]`).value === value, `${name} was not retained after the actual form swap`)
          assert(!request.url.includes(encodeURIComponent(value)), `${name} leaked into a refresh URL`)
        }
        assert(JSON.parse(editorText('additional')).fixture_marker === 'additional contents survive guided swaps',
          'Additional editor contents were erased by refresh')
      }
      checkSecrets(await refresh('#image_uuid', '', ZVOL_IMAGE))
      checkSecrets(await refresh('#brand', 'kvm', 'bhyve'))
      const nicTag = [...$('#nic_tag').options].find(option => option.value).value
      checkSecrets(await refresh('#nic_tag', nicTag))
      checkSecrets(await refresh('#nic_tag', '', nicTag))
      checkSecrets(await refresh('#ipv4_setup', 'auto', 'static'))
      input('#ipv4_ip', '192.0.2.10')
      checkSecrets(await refresh('#ipv6_setup', 'auto', 'static'))
      input('#ipv6_ip', '2001:db8::10')
      assert(win.location.href === provisionUrl, 'A form refresh changed the direct provisioning URL or pushed values into browser history')
      pass('All five dependent controls use secret-preserving POST refreshes; rapid changes keep the latest selection')

      for (const [cap, expected] of [['', '200'], ['100', '200'], ['200', '200'], ['500', '500']]) {
        input('#cpu_cap', cap)
        input('#vcpus', '2', true)
        assert($('#cpu_cap').value === expected, `vCPUs=2 with cap ${cap || 'blank'} did not produce ${expected}`)
      }
      input('#ipv4_prefix', '0', true)
      input('#ipv6_prefix', '0', true)
      checkSecrets(await refresh('#brand', 'kvm', 'bhyve'))
      assert($('#ipv4_prefix').value === '0' && $('#ipv6_prefix').value === '0', 'Zero prefixes did not survive POST refresh')
      let payload = assemble()
      assert(payload.nics[0].ips.includes('192.0.2.10/0') && payload.nics[0].ips.includes('2001:db8::10/0'),
        'Zero prefixes were not encoded into the actual final editor')
      input('#ipv4_prefix', '32', true)
      input('#ipv6_prefix', '128', true)
      checkSecrets(await refresh('#brand', 'kvm', 'bhyve'))
      assert($('#ipv4_prefix').value === '32' && $('#ipv6_prefix').value === '128', 'Maximum prefixes did not survive POST refresh')
      payload = assemble()
      assert(payload.nics[0].ips.includes('192.0.2.10/32') && payload.nics[0].ips.includes('2001:db8::10/128'),
        'Maximum prefixes were not encoded into the actual final editor')
      input('#alias', `${OWNED_ALIAS}-edited`)
      assert(assemble().uuid === generatedUuid && assemble().uuid === generatedUuid, 'Guided edits or unchanged assembly regenerated the UUID')
      pass('CPU caps preserve higher limits; /0, IPv4 /32 and IPv6 /128 survive refresh and NIC encoding; UUID is stable')

      const retainedAdditional = editorText('additional')
      const retainedFinal = editorText('final')
      await refresh('#image_uuid', '')
      visibleActions(false)
      assert(win.getComputedStyle($('#guided-tab')).display !== 'none', 'Clearing the image did not return to Guided Form')
      assert(editorText('additional') === retainedAdditional && editorText('final') === retainedFinal,
        'Clearing the image erased additional/final editor contents')
      await refresh('#image_uuid', ZVOL_IMAGE)
      visibleActions(true)
      assert(editorText('additional') === retainedAdditional && editorText('final') === retainedFinal,
        'Reselecting an image erased additional/final editor contents')
      await load(`/provision?image_uuid=${UNKNOWN_IMAGE}`)
      visibleActions(false)
      await load('/provision')
      visibleActions(false)
      await load(`/provision?image_uuid=${NATIVE_IMAGE}`)
      visibleActions(true)
      pass('Unknown/empty direct URLs hide actions; clearing and reselecting preserve both real editor documents')

      // Explicit controlled local metadata fixture, not a claim that the normal
      // native-image UI exposes a root password field.
      const metadataFixture = doc.createElement('label')
      metadataFixture.dataset.controlledMetadataFixture = ''
      metadataFixture.textContent = 'FIXTURE ONLY — controlled native root password input (not normal native UI)'
      const password = doc.createElement('input')
      password.name = 'root_pw'
      password.type = 'password'
      metadataFixture.append(password)
      $('#provision').append(metadataFixture)
      input('[data-controlled-metadata-fixture] input', secrets.root_pw)
      input('#root_authorized_keys', secrets.root_authorized_keys)
      input('#user_script', secrets.user_script)
      input('#alias', OWNED_ALIAS)
      const additional = {
        customer_metadata: {
          root_authorized_keys: 'additional-fixture-key',
          'user-script': 'additional-fixture-script',
          customer_extra: 'customer-noncollision'
        },
        internal_metadata: {
          root_pw: 'additional-fixture-password',
          'operator-script': 'additional-fixture-operator',
          internal_extra: 'internal-noncollision'
        }
      }
      editAdditional(additional)
      input('#merge', 'extend', true)
      payload = assemble()
      assert(payload.internal_metadata.root_pw === secrets.root_pw &&
        payload.internal_metadata['operator-script'].includes('/usr/sbin/mdata-get root_authorized_keys'),
      'Controlled full metadata assembly lost root password or generated SSH operator-script')
      assert(payload.customer_metadata.root_authorized_keys === secrets.root_authorized_keys &&
        payload.customer_metadata['user-script'] === secrets.user_script &&
        payload.customer_metadata.customer_extra === 'customer-noncollision' &&
        payload.internal_metadata.internal_extra === 'internal-noncollision', 'Extend did not key-merge metadata with guided precedence')
      const nativeGeneratedUuid = payload.uuid
      input('#merge', 'replace', true)
      payload = assemble()
      assert(payload.customer_metadata.root_authorized_keys === 'additional-fixture-key' &&
        payload.customer_metadata['user-script'] === 'additional-fixture-script' &&
        payload.internal_metadata.root_pw === 'additional-fixture-password' &&
        payload.internal_metadata['operator-script'] === 'additional-fixture-operator', 'Replace did not give additional metadata precedence')
      input('#merge', 'ignore', true)
      payload = assemble()
      assert(!('brand' in payload) && !('alias' in payload) && payload.uuid === nativeGeneratedUuid &&
        JSON.stringify(payload.customer_metadata) === JSON.stringify(additional.customer_metadata) &&
        JSON.stringify(payload.internal_metadata) === JSON.stringify(additional.internal_metadata), 'Ignore did not use additional properties only')
      metadataFixture.remove()
      input('#merge', 'extend', true)
      editAdditional({})
      pass('Controlled local metadata fixture (not normal native UI): root password, SSH operator-script and merge collision strategies')

      const nativeNicTag = [...$('#nic_tag').options].find(option => option.value).value
      await refresh('#nic_tag', nativeNicTag)
      await refresh('#ipv4_setup', 'static')
      input('#ipv4_ip', '192.0.2.20')
      const raceCases = [
        ['alias input', () => input('#alias', `${OWNED_ALIAS}-race`)],
        ['merge selection', () => input('#merge', 'replace', true)],
        ['network input', () => input('#ipv4_ip', '192.0.2.21')],
        ['additional metadata edit', () => editAdditional({ customer_metadata: { race_fixture: 'new revision' } })]
      ]
      for (const [description, mutate] of raceCases) {
        const gate = observer.hold(isPost('/provision/validate'))
        click('#validate-button')
        await gate.arrived()
        assert(!doc.querySelector('#validate-results .validation'), 'Validation success was processed before the native load gate released')
        mutate()
        assert($('#create-button').disabled, `${description} failed to disable Create before delayed response processing`)
        gate.release()
        await processed(gate.record)
        await pause(40)
        assert($('#create-button').disabled && !doc.querySelector('#validate-results .validation'),
          `Obsolete actual server validation enabled Create or inserted results after ${description}`)
        pass(`Delayed actual XHR response ownership rejects success after ${description}`)
      }

      input('#alias', OWNED_ALIAS)
      input('#merge', 'extend', true)
      editAdditional({})
      await validate()
      const views = { ...win.editors }
      const beforeNotification = {
        additional: editorText('additional'),
        final: editorText('final'),
        validation: $('#validate-results').innerHTML
      }
      unrelatedSettlements(doc)
      assert(win.editors.additional === views.additional && win.editors.final === views.final &&
        $('#additional-tab').querySelectorAll('.cm-editor').length === 1 && $('#final-tab').querySelectorAll('.cm-editor').length === 1,
      'Unrelated settlement lifecycle events duplicated or replaced CodeMirror editors')
      assert(editorText('additional') === beforeNotification.additional && editorText('final') === beforeNotification.final &&
        $('#validate-results').innerHTML === beforeNotification.validation && !$('#create-button').disabled,
      'Unrelated settlement lifecycle events erased documents or valid state')
      pass('Unrelated settlement lifecycle events preserve editor identity, editor counts, documents and validation (fixture seam)')

      editAdditional('{ malformed fixture JSON')
      const beforeMalformed = requests.length
      click('#validate-button')
      // Native disabled controls suppress .click(); dispatching the real click
      // event additionally exercises payload cancellation if a caller bypasses it.
      $('#create-button').dispatchEvent(new win.MouseEvent('click', { bubbles: true, cancelable: true }))
      await pause(100)
      assert(!requests.slice(beforeMalformed).some(request => isPost('/provision/validate')(request) || isPost('/provision')(request)),
        'Malformed Additional JSON submitted a Validate/Create request or stale final payload')
      assert($('#create-button').disabled && !doc.querySelector('#validate-results .validation'),
        'Malformed Additional JSON retained a stale successful validation')
      pass('Malformed Additional JSON cancels actual Validate/Create submission and invalidates prior success')

      listFixture = await openListFixture()
      await listFixture.poll([0, 0, 0, 0])
      pass('Actual seven-second empty-inventory poll preserves the same timer host and focused filter')
      input('#ram', '256')
      input('#cpu_cap', '100')
      input('#quota', '2')
      editAdditional({ uuid: OWNED_VM, autoboot: false, firewall_enabled: false })
      const validated = await validate()
      const validatedBytes = payloadOf(validated)
      assert(JSON.parse(validatedBytes).uuid === OWNED_VM, 'Explicit acceptance UUID did not win over the generated UUID')
      const unchanged = assemble()
      assert(unchanged.uuid === OWNED_VM && editorText('final') === validatedBytes && !$('#create-button').disabled,
        'Unchanged assembly changed bytes/UUID or invalidated successful validation')
      const beforeCreate = requests.length
      const successOpener = $('#create-button')
      const successBackground = captureBackground()
      click('#create-button')
      const created = await newRequest(beforeCreate, isPost('/provision'), 'actual acceptance-owned Create POST')
      await processed(created)
      noStore(created)
      assert(payloadOf(created) === validatedBytes, 'Actual Create payload bytes differ from successfully validated bytes')
      await until(() => doc.querySelector('#modal-title') && $('#modal-title').textContent.includes('Provision successful'),
        'actual server provisioning success dialog')
      assert((await listHtml()).includes(OWNED_VM), 'Successful creation did not appear in the real instance list')
      pass('Unchanged Validate→Create sends byte-identical payload and explicit UUID; only the fixed acceptance VM is created')
      await exerciseModal('Provision successful', successOpener, successBackground)
      await listFixture.poll([1, 1, 0.25, 2])
      pass('Actual creation poll updates summary allocations and rows together, reapplies filter and preserves filter focus')

      const oldRoot = root()
      const removedViews = { ...win.editors }
      const navigationGate = observer.hold(isPost('/provision/validate'))
      click('#validate-button')
      await navigationGate.arrived()
      await navigateInstances()
      assert(!oldRoot.isConnected && removedViews.additional.destroyed && removedViews.final.destroyed,
        'HTMX navigation did not destroy the removed provisioning editors')
      assert(win.editors.additional !== removedViews.additional && win.editors.final !== removedViews.final,
        'Navigation retained removed editors in window.editors')
      const beforeNewPage = $('#content')
      focusLink($('[data-hx-get="/provision"]'), '/provision')
      click('[data-hx-get="/provision"]')
      await until(() => doc.querySelector('#content[data-provision-root]') && doc.querySelector('#content') !== beforeNewPage &&
        win.editors.additional && win.editors.final, 'new provisioning root after real navigation')
      await refresh('#image_uuid', NATIVE_IMAGE)
      navigationGate.release()
      await processed(navigationGate.record)
      await pause(40)
      assert($('#create-button').disabled && !doc.querySelector('#validate-results .validation'),
        'A detached-root validation response affected the new provisioning page')
      assert(assemble().uuid !== nativeGeneratedUuid && win.editors.additional !== removedViews.additional,
        'Leaving provisioning retained its generated UUID or editor state')
      pass('Real HTMX navigation destroys removed editors and UUID state; detached validation cannot affect the new page')
      await exerciseViewerAndNavigation()

      await navigateInstances()
      const beforeDetailsSettle = observer.settlements.length
      click(`[data-hx-get="/instances/${OWNED_VM}"]`)
      await until(() => doc.querySelector(`[data-hx-delete="/instances/${OWNED_VM}"]`) &&
        observer.settlements.slice(beforeDetailsSettle).some(detail => detail.pathInfo && detail.pathInfo.requestPath === `/instances/${OWNED_VM}`),
      'owned VM details and HTMX settlement')
      const beforeDelete = requests.length
      click(`[data-hx-delete="/instances/${OWNED_VM}"]`)
      const deleted = await newRequest(beforeDelete,
        request => request.method === 'DELETE' && request.path === `/instances/${OWNED_VM}`, 'actual acceptance-owned Delete request')
      await processed(deleted)
      await until(() => doc.querySelector('#notifications') && $('#notifications').textContent.includes('successfully deleted'),
        'actual owned-VM deletion notification')
      assert(!(await listHtml()).includes(OWNED_VM), 'Acceptance-owned VM remains in the real instance list after deletion')
      createSent = false
      pass('Actual UI deletion removes only the VM created by this run')
      await listFixture.poll([0, 0, 0, 0])
      pass('Actual deletion poll returns one→zero with the same live poller, unique IDs, resource totals and retained filter focus/text')
      await errorAndRemovedOpenerCases()
      await hvmDiskDisplayCase()

      const provisioningRequests = requests.filter(request => request.path.startsWith('/provision'))
      assert(provisioningRequests.every(request => request.method === 'POST' || request.method === 'GET'), 'Unexpected provisioning request method')
      assert(provisioningRequests.filter(request => request.method === 'GET').every(request => !new URL(request.url).search),
        'A guided refresh used a GET query')
      assert(!win.localStorage.getItem('htmx-history-cache') || !Object.values(secrets).some(secret =>
        win.localStorage.getItem('htmx-history-cache').includes(secret)), 'Provisioning secrets entered HTMX localStorage history')
      pass('Observed requests and HTMX history contain no provisioning secrets in URLs or cached snapshots')
    } catch (error) {
      failure = error
    } finally {
      try {
        await cleanupOwnedVm()
      } catch (error) {
        failure = failure ? new AggregateError([failure, error], 'Browser regression and owned-fixture cleanup failed') : error
      }
      if (observer) observer.cleanup()
      if (listFixture) listFixture.cleanup()
      running = false
      label.textContent = failure
        ? `FIXTURE ONLY — FAILED after ${checks.length} checks: ${failure.message}`
        : `FIXTURE ONLY — ${checks.length} browser regression checks passed; acceptance VM removed`
    }
    if (failure) throw failure
    return {
      fixtureOnly: true,
      passed: checks.length,
      checks,
      requests: requests.map(({ method, path, status, aborted, transport }) => ({ method, path, status, aborted: !!aborted, transport: transport || 'xhr' })),
      surface: frame.title
    }
  }
})()
