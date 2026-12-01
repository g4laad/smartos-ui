/*
 * FIXTURE ONLY. Start the isolated app with:
 *   DEV_FIXTURE_DIR="$(node test/settings/browser-fixture.cjs)" make devrun
 * Log in, load this script, then await window.runSmartosSettingsRegressions().
 * Exercises actual pages, controls, HTMX and native fixture commands. Linux
 * fixture success does not certify SmartOS vmadm semantics or guest activation.
 */
(() => {
  'use strict'
  const ID = '00000000-0000-0000-0000-000000000501'
  const URL = `/instances/${ID}/settings`
  let running = false

  window.runSmartosSettingsRegressions = async () => {
    if (!['localhost', '127.0.0.1'].includes(location.hostname)) throw new Error('FIXTURE ONLY: localhost required')
    if (running) throw new Error('Settings regressions already running')
    running = true
    const assert = (value, message) => { if (!value) throw new Error(message) }
    const until = async (predicate, description) => {
      const deadline = performance.now() + 12000
      while (!predicate()) {
        if (performance.now() > deadline) throw new Error(`Timed out: ${description}`)
        await new Promise(resolve => setTimeout(resolve, 20))
      }
    }
    const fixture = document.createElement('section')
    const label = document.createElement('h2')
    label.textContent = 'FIXTURE ONLY — real settings workflow and stale second editor'
    const frames = [document.createElement('iframe'), document.createElement('iframe')]
    for (const [index, frame] of frames.entries()) {
      frame.title = `FIXTURE ONLY — settings editor ${index + 1}`
      frame.style.cssText = 'display:block;width:100%;height:650px;border:2px solid #d97706'
    }
    fixture.append(label, ...frames)
    document.body.append(fixture)
    const requests = []
    try {
      await Promise.all(frames.map(frame => new Promise(resolve => {
        frame.addEventListener('load', resolve, { once: true })
        frame.src = URL
      })))
      for (const frame of frames) {
        const doc = frame.contentDocument
        assert(doc.querySelector('#settings-alias')?.value === 'settings-browser-owned',
          'Refusing mutation: expected untouched isolated settings fixture; start a fresh fixture')
        assert(doc.querySelector('#content').getAttribute('data-hx-history') === 'false', 'Settings history is not disabled')
        assert(!doc.documentElement.outerHTML.includes('SETTINGS_FIXTURE_SECRET'), 'Guest secret reached the settings editor')
        doc.addEventListener('htmx:afterRequest', event => {
          const xhr = event.detail.xhr
          requests.push({
            path: event.detail.pathInfo?.requestPath,
            status: xhr.status,
            cache: xhr.getResponseHeader('Cache-Control'),
            response: xhr.responseText
          })
        })
      }
      const first = frames[0].contentDocument
      const firstWindow = frames[0].contentWindow
      first.querySelector('#settings-alias').value = 'settings-browser-owned-updated'
      first.querySelector('#settings-alias').dispatchEvent(new firstWindow.Event('input', { bubbles: true }))
      first.querySelector('#settings-autoboot').value = 'false'
      first.querySelector('#settings-autoboot').dispatchEvent(new firstWindow.Event('change', { bubbles: true }))
      first.querySelector('#settings-cpu-cap').value = '0'
      first.querySelector('#settings-cpu-cap').dispatchEvent(new firstWindow.Event('input', { bubbles: true }))
      first.querySelector('#settings-cpu-shares').value = '227'
      first.querySelector('#settings-cpu-shares').dispatchEvent(new firstWindow.Event('input', { bubbles: true }))
      first.querySelector('#settings-physical').value = '512'
      first.querySelector('#settings-locked').value = '256'
      first.querySelector('#settings-swap').value = '1024'
      first.querySelector('#settings-quota').value = '20'
      first.querySelector('button[type=submit]').click()
      await until(() => first.querySelector('section[aria-label="Settings preview"]'), 'real before/after preview')
      assert(first.querySelector('table').textContent.includes('settings-browser-owned-updated'), 'Preview lacks proposed alias')
      assert(first.querySelector('table').textContent.includes('Enabled') && first.querySelector('table').textContent.includes('Disabled'), 'Preview lacks autoboot before/after values')
      assert(first.querySelector('table').textContent.includes('317% of one CPU') && first.querySelector('table').textContent.includes('No cap (unlimited)'), 'Preview lacks CPU cap units or explicit unlimited value')
      assert(first.querySelector('table').textContent.includes('113 shares') && first.querySelector('table').textContent.includes('227 shares'), 'Preview lacks relative CPU share weights')
      assert(first.querySelector('table').textContent.includes('Physical memory limit (MiB)') && first.querySelector('table').textContent.includes('Zone filesystem quota (GiB'), 'OS preview lacks explicit units')
      const observed = await fetch(URL, { cache: 'no-store' })
      assert(observed.headers.get('Cache-Control') === 'no-store', 'Settings GET can be cached')
      const observedDoc = new DOMParser().parseFromString(await observed.text(), 'text/html')
      assert(observedDoc.querySelector('#settings-alias').value === 'settings-browser-owned', 'Preview mutated native settings')
      assert(observedDoc.querySelector('#settings-autoboot').value === 'true', 'Preview changed autoboot')
      assert(observedDoc.querySelector('#settings-cpu-cap').value === '317', 'Preview changed CPU cap')
      assert(observedDoc.querySelector('#settings-cpu-shares').value === '113', 'Preview changed CPU shares')
      assert(observedDoc.querySelector('#settings-physical').value === '256' && observedDoc.querySelector('#settings-quota').value === '12', 'Preview changed OS limits')
      const apply = [...first.querySelectorAll('button')].find(button => button.textContent.trim() === 'Apply settings')
      assert(apply, 'Real apply control missing')
      apply.click()
      await until(() => first.querySelector('[role=status]') && first.querySelector('#settings-alias'), 'authoritative result after native update')
      assert(first.querySelector('#settings-alias').value === 'settings-browser-owned-updated', 'Updated alias not re-read')
      assert(first.querySelector('#settings-autoboot').value === 'false', 'Updated autoboot not re-read')
      assert(first.querySelector('#settings-cpu-cap').value === '0', 'Uncapped CPU setting was not re-read')
      assert(first.querySelector('#settings-cpu-shares').value === '227', 'CPU share weight was not re-read')
      assert(first.querySelector('#settings-physical').value === '512' && first.querySelector('#settings-locked').value === '256' && first.querySelector('#settings-swap').value === '1024' && first.querySelector('#settings-quota').value === '20', 'OS memory/quota settings were not re-read')
      const second = frames[1].contentDocument
      second.querySelector('#settings-alias').value = 'settings-browser-owned-stale'
      second.querySelector('button[type=submit]').click()
      await until(() => second.querySelector('[role=alert]'), 'stale second editor rejection')
      assert(second.querySelector('[role=alert]').textContent.includes('changed since this edit began'), 'Stale error was not visible')
      assert(![...second.querySelectorAll('button')].some(button => button.textContent.includes('Apply settings')), 'Stale edit still offers apply')
      const finalResponse = await fetch(URL, { cache: 'no-store' })
      const finalDoc = new DOMParser().parseFromString(await finalResponse.text(), 'text/html')
      assert(finalDoc.querySelector('#settings-alias').value === 'settings-browser-owned-updated', 'Stale edit overwrote applied settings')
      assert(finalDoc.querySelector('#settings-cpu-cap').value === '0' && finalDoc.querySelector('#settings-cpu-shares').value === '227', 'Stale editor overwrote CPU settings')
      await until(() => requests.length >= 3, 'actual HTMX request completion')
      for (const request of requests) {
        assert(request.status === 200 && request.cache === 'no-store', 'Settings HTMX response must be swappable and uncacheable')
        assert(!request.response.includes('SETTINGS_FIXTURE_SECRET'), 'Guest secret reached an editor response')
      }
      return { passed: ['real preview is non-mutating', 'alias/autoboot apply and authoritative re-read', 'CPU cap zero and relative shares preview/apply', 'stale editor rejected', 'no-store and no secret roundtrip'], requests }
    } finally {
      running = false
      // Keep real result frames visible for inspection; no response DOM is fabricated.
    }
  }
})()
