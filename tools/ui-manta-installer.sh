#!/bin/bash

#
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at http://mozilla.org/MPL/2.0/.
#

#
# Copyright 2026 MNX Cloud, Inc.
#

set -o pipefail

usage() {
    echo "Usage: $0 [-b BRANCH] [-n]" >&2
    return 1
}

BRANCH=master
NOT_REALLY=0
while getopts "b:n" options; do
    case $options in
        b) BRANCH=$OPTARG ;;
        n) NOT_REALLY=1 ;;
        *) usage; exit 1 ;;
    esac
done
shift $((OPTIND - 1))
[[ $# == 0 && -n "$BRANCH" && "$BRANCH" != *..* && "$BRANCH" != */* &&
    "$BRANCH" != *[[:space:][:cntrl:]]* ]] || { usage; exit 1; }

MANTA_URL=https://us-central.manta.mnx.io
LATEST_URI="/Joyent_Dev/public/builds/smartos-ui/${BRANCH}-latest"
CURL=(curl --fail --show-error --silent --location --proto '=https' --proto-redir '=https')
latest=$("${CURL[@]}" "${MANTA_URL}${LATEST_URI}") || exit 1
version=${latest##*/}
[[ -n "$version" && "$version" != *..* && "$version" != *[[:space:][:cntrl:]]* ]] || {
    echo "Invalid latest release" >&2
    exit 1
}
url="${MANTA_URL}/Joyent_Dev/public/builds/smartos-ui/${version}/smartos-ui/uiadm.sh"
if (( NOT_REALLY == 1 )); then
    printf '%s\n' "$url"
    exit 0
fi

umask 077
installer=$(mktemp /tmp/ui-installer.XXXXXX) || exit 1
trap 'rm -f "$installer"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
"${CURL[@]}" -o "$installer" "$url" || exit 1
chmod 0700 "$installer" || exit 1
"$installer" install -b "$BRANCH" "$version"
exit $?
