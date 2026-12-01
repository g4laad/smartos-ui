#!/bin/bash
#
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at http://mozilla.org/MPL/2.0/.
#

#
# Copyright 2026 MNX Cloud, Inc.
#

mkdir -p /var/run/smartos_ui || exit 1

UI_BIND_HTTP_ADDRESS="127.0.0.1:8880" UI_BIND_HTTPS_ADDRESS="127.0.0.1:4443" exec ./bin/ui
