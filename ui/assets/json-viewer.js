/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

import { $, $$ } from './global'
import {
  EditorView,
  EditorState,
  basicSetup,
  json,
  oneDark
} from './codemirror.mjs'

const viewers = new WeakMap()

// Setup a read-only CodeMirror instance for JSON viewing
export const setupJSONViewer = () => {
  $$('.json-viewer').forEach($element => {
    if (viewers.has($element)) return

    // Parse the JSON so we can print it formatted
    let text = $($element.dataset.content).value
    try {
      text = JSON.stringify(JSON.parse(text), null, 2)
    } catch (e) {
      window.alert('Failed parsing JSON')
    }

    viewers.set($element, new EditorView({
      doc: text,
      extensions: [
        basicSetup,
        json(),
        oneDark,
        EditorState.readOnly.of(true)
      ],
      parent: $element
    }))
  })
}

export const cleanupJSONViewer = element => {
  if (element.nodeType !== window.Node.ELEMENT_NODE) return
  const hosts = []
  if (element.matches('.json-viewer')) hosts.push(element)
  hosts.push(...element.querySelectorAll('.json-viewer'))
  for (const host of hosts) {
    const editor = viewers.get(host)
    if (!editor) continue
    editor.destroy()
    viewers.delete(host)
  }
}
