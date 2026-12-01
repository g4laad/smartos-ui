/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

import htmx from 'htmx.org'
import { $, $$ } from './global'
import { setupProvisioningForm } from './provision'
import { setupJSONViewer } from './json-viewer'
import { removeMe } from './htmx-extensions'

import './tableFilter'

import 'sortable-tablesort'

removeMe(htmx)

document.addEventListener('DOMContentLoaded', () => {
  const modalRequests = new WeakMap()
  let modal = null
  let observedModalHost = null

  const focusElement = element => {
    if (!element || !element.isConnected || element.closest('[inert]')) return false
    if (!element.hasAttribute('tabindex') && element.tabIndex < 0) {
      element.setAttribute('tabindex', '-1')
      element.addEventListener('blur', () => element.removeAttribute('tabindex'), { once: true })
    }
    element.focus({ preventScroll: true })
    return document.activeElement === element
  }

  const restoreFocus = opener => {
    if (focusElement(opener)) return
    const main = $('#main')
    if (main && !focusElement(main.querySelector('h1, h2, h3, h4, h5, h6'))) focusElement(main)
  }

  const dialogControls = dialog => [...dialog.querySelectorAll(
    'a[href], area[href], button, input:not([type=hidden]), select, textarea, iframe, object, embed, [tabindex], [contenteditable=true]'
  )].filter(element => element.tabIndex >= 0 &&
    !element.matches(':disabled') && !element.closest('[inert]') &&
    element.getClientRects().length && window.getComputedStyle(element).visibility !== 'hidden')

  const focusDialog = () => {
    if (!modal) return
    const controls = dialogControls(modal.dialog)
    focusElement(controls.find(element => element.hasAttribute('autofocus')) || controls[0] || modal.dialog)
  }

  const restoreBackground = () => {
    for (const [element, inert] of modal.background) element.inert = inert
  }

  const finishModal = () => {
    if (!modal) return
    const { opener } = modal
    restoreBackground()
    modal = null
    restoreFocus(opener)
  }

  const makeBackgroundInert = host => {
    // Inert siblings along the host's ancestry, never the dialog's ancestor.
    for (let element = host; element && element !== document.body; element = element.parentElement) {
      for (const sibling of element.parentElement.children) {
        if (sibling === element) continue
        if (!modal.background.has(sibling)) modal.background.set(sibling, sibling.inert)
        sibling.inert = true
      }
    }
  }

  const synchronizeModal = request => {
    const host = $('#modal')
    if (host !== observedModalHost) {
      modalObserver.disconnect()
      modalObserver.observe(document.body, { childList: true })
      if (host) modalObserver.observe(host, { childList: true, subtree: true })
      observedModalHost = host
    }
    const dialog = host?.querySelector('[role=dialog]')
    if (!dialog) {
      finishModal()
      return
    }
    const changed = modal?.dialog !== dialog
    if (!modal) {
      modal = { dialog, opener: request?.opener || document.activeElement, background: new Map() }
    } else if (changed) {
      modal.dialog = dialog
      if (request) modal.opener = request.opener
    }
    makeBackgroundInert(host)
    if (changed || !dialog.contains(document.activeElement)) focusDialog()
  }

  const modalObserver = new window.MutationObserver(() => synchronizeModal())
  synchronizeModal()

  htmx.on('htmx:beforeRequest', event => {
    const { elt, xhr } = event.detail
    const fromModal = !!modal?.dialog.contains(elt)
    modalRequests.set(xhr, {
      opener: fromModal ? modal.opener : elt,
      fromModal
    })
  })

  htmx.on('htmx:afterSwap', event => {
    const request = modalRequests.get(event.detail.xhr)
    synchronizeModal(request)
    // A close action can navigate after its opener has already been removed.
    if (!modal && request?.fromModal) restoreFocus(request.opener)
  })

  const closeModal = () => {
    const host = $('#modal')
    if (host) host.replaceChildren()
    finishModal()
  }

  // HTMX's control-level click handler runs first. Do not cancel the event or
  // clean up its request listeners: action buttons still navigate and scroll.
  document.body.addEventListener('click', event => {
    const button = event.target.closest?.('.modal-close')
    if (button && modal?.dialog.contains(button)) closeModal()
  })

  document.addEventListener('keydown', event => {
    if (!modal) return
    if (event.key === 'Escape') {
      event.preventDefault()
      closeModal()
    } else if (event.key === 'Tab') {
      const controls = dialogControls(modal.dialog)
      const first = controls[0]
      const last = controls[controls.length - 1]
      const active = document.activeElement
      if (!first || !modal.dialog.contains(active) || active === modal.dialog ||
        (event.shiftKey ? active === first : active === last)) {
        event.preventDefault()
        focusElement((event.shiftKey ? last : first) || modal.dialog)
      }
    }
  }, true)

  document.addEventListener('focusin', event => {
    if (modal && !modal.dialog.contains(event.target)) focusDialog()
  })

  // Handle closing notifications
  $('#notifications').addEventListener('click', e => {
    const $target = e.target.classList.contains('notification-close')
      ? e.target
      : e.target.closest('.notification-close')
    if ($target) {
      const $notification = $($target.dataset.target)
      if ($notification) {
        $notification.remove()
      }
    }
  })

  /*
  * Update the sidebar navigation to show the currently selected view.
  * This will occur automatically on a full page reload but we must handle it
  * on our own when navigating via HTMX.
  */
  htmx.on('htmx:pushedIntoHistory', ({ detail: { path } }) => {
    const active = 'active-sidebar-nav'
    const inactive = 'inactive-sidebar-nav'
    $$('.main-nav').forEach($element => {
      const match = $element.dataset.hxGet === path
      $element.classList.remove(match ? inactive : active)
      $element.classList.add(match ? active : inactive)
    })
  })

  /*
  * The provisioning form has a bit of extra javascript to setup the JSON
  * editors, merge additional properties and build NIC objects
  * this has to be initialized dynamically as the elements we rely on come
  * and go in the DOM
  */
  htmx.on('htmx:afterSettle', ({ detail: { pathInfo: { requestPath } } }) => {
    if (requestPath === '/provision' &&
      document.location.pathname === '/provision') {
      setupProvisioningForm()
    } else {
      setupJSONViewer()
    }
  })

  /*
   * If user does a full refresh or navigates to the provision page manually
   * we need to setup the forms here too.
   */
  if (document.location.pathname === '/provision') {
    setupProvisioningForm()
  } else {
    setupJSONViewer()
  }

  /*
   * When a notification is loaded which contains a redirect, it will also
   * have a data-created-at attribute. If the current path does not equal
   * the value in that attribute, do not redirect.
   */
  htmx.on('htmx:beforeRequest', e => {
    if (e.target.dataset.createdAt &&
      document.location.pathname !== e.target.dataset.createdAt) {
      e.preventDefault()
    }
  })

  /*
  * If you click the "Available Images" button on the Images view, then quickly
  * navigate elsewhere before it has loaded, you will be redirected back to the
  * "Available Images" view when it loads instead of aborting the request like
  * the other side-panel navigation entries which use hx-sync. Using hx-sync
  * higher in the DOM tree (such as on the body element) breaks how we handle
  * notifications and modals so this event handler is used to prevent the
  * unexpected redirect from occurring.
  * We should probably implement a more generic convention for handling these
  * kind of situations but the "Available Images" button is currently the only
  * place this occurs.
  */
  htmx.on('htmx:beforeSwap', e => {
    const { detail: { pathInfo, requestConfig } } = e

    /*
     * On the first run when no images are yet available, the "Import Images"
     * buttons are exempt from this check (else they don't work)
     */
    if (requestConfig.elt.dataset && requestConfig.elt.dataset.skipSwapCheck) {
      return
    }

    if (pathInfo.requestPath === '/import' &&
      document.location.pathname !== '/images') {
      e.preventDefault()
    }
  })

  /*
   * Respond to an element removal request from the server. This is currently
   * used when an image is successfully imported. The row in the table of
   * available images is removed without a full page or view reload.
   */
  document.body.addEventListener('removeElement', ({ detail: { id } }) => {
    const element = document.getElementById(id)
    if (!element) {
      console.error('Requested element to remove not found', id)
    }
    element.remove()
  })
})
