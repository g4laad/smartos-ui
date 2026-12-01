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

# These are deliberately not environment overrides. Sourced test shells may
# replace URL_PREFIX after loading the production functions.
URL_PREFIX=https://us-central.manta.mnx.io/Joyent_Dev/public/builds/smartos-ui
INSTALL_PREFIX=/opt/smartos/ui
EXECUTOR_FMRI=svc:/system/smartdc/smartos-ui-executor
EXECUTOR_MANIFEST=/var/svc/manifest/site/smartos-ui-executor.xml
UI_FMRI=svc:/system/smartdc/smartos-ui
UI_MANIFEST=/var/svc/manifest/site/smartos-ui.xml

CURL=(curl --fail --show-error --location --proto '=https'
    --proto-redir '=https' --silent)
VCURL=(curl --fail --show-error --location --proto '=https'
    --proto-redir '=https' --progress-bar)

RELEASE_FILES=(
    root/opt/smartos/ui/bin/ui
    root/opt/smartos/ui/bin/executor
    root/opt/smartos/ui/bin/ui.sh
    root/opt/smartdc/bin/uiadm
    root/var/svc/manifest/site/smartos-ui.xml
    root/var/svc/manifest/site/smartos-ui-executor.xml
)
RELEASE_DIRS=(
    root/ root/opt/ root/opt/smartos/ root/opt/smartos/ui/
    root/opt/smartos/ui/bin/ root/opt/smartdc/ root/opt/smartdc/bin/
    root/var/ root/var/svc/ root/var/svc/manifest/
    root/var/svc/manifest/site/
)

eecho() { printf '%s\n' "$*" >&2; }
vecho() {
    if [[ ${VERBOSE:-0} -gt 0 ]]; then
        printf '%s\n' "$*"
    fi
    return 0
}
fail() { eecho "uiadm: $*"; return 1; }

usage() {
    eecho "Usage: uiadm [-v] avail [-b BRANCH] | info | remove"
    eecho "       uiadm [-v] install [-b BRANCH] VERSION [ROOT]"
    return 1
}

vcurl() {
    if [[ ${VERBOSE:-0} -gt 0 ]]; then
        "${VCURL[@]}" "$@"
    else
        "${CURL[@]}" "$@"
    fi
}
vsvcadm() {
    if [[ ${VERBOSE:-0} -gt 0 ]]; then svcadm -v "$@"; else svcadm "$@"; fi
}
vsvccfg() {
    if [[ ${VERBOSE:-0} -gt 0 ]]; then svccfg -v "$@"; else svccfg "$@"; fi
}
vtar() {
    # Verbose extraction is useful, but listing stdout is a validation protocol.
    if [[ ${VERBOSE:-0} -gt 0 && $1 == --extract ]]; then
        gtar --verbose "$@"
    else
        gtar "$@"
    fi
}

valid_component() {
    local LC_ALL=C
    [[ $1 =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ && $1 != *..* ]] ||
        { fail "Invalid release version or branch"; return 1; }
}

normalize_root() {
    [[ $1 == /* && $1 != *[[:cntrl:]]* && -d $1 ]] ||
        { fail "ROOT must be an existing absolute directory"; return 1; }
    (cd -P -- "$1" && pwd -P) ||
        { fail "Cannot resolve installation root"; return 1; }
}

resolve_version() {
    local version=$1 branch=$2 pointer
    valid_component "$version" || return 1
    valid_component "$branch" || return 1
    if [[ $version == latest ]]; then
        pointer=$(vcurl "${URL_PREFIX}/${branch}-latest") ||
            { fail "Cannot download latest release pointer"; return 1; }
        [[ -n $pointer && $pointer != *..* &&
            $pointer != *[[:space:][:cntrl:]]* &&
            ( $pointer != *://* || $pointer == "$URL_PREFIX/"* ) ]] ||
            { fail "Invalid latest release pointer"; return 1; }
        version=${pointer##*/}
        valid_component "$version" || return 1
        [[ $version != latest ]] ||
            { fail "Latest pointer does not identify a release"; return 1; }
    fi
    printf '%s\n' "$version"
}

download_release() {
    local version=$1 staging=$2 basename
    valid_component "$version" || return 1
    basename=smartos-ui-${version}.tar.gz
    vcurl --output "$staging/$basename" \
        "${URL_PREFIX}/${version}/smartos-ui/$basename" ||
        { fail "Archive download failed"; return 1; }
    vcurl --output "$staging/$basename.sha256" \
        "${URL_PREFIX}/${version}/smartos-ui/$basename.sha256" ||
        { fail "Checksum download failed"; return 1; }
}

verify_release() {
    local archive=$1 checksum=$2 expected=$3 line bytes digest
    [[ -f $archive && ! -L $archive && -s $archive &&
        -f $checksum && ! -L $checksum ]] ||
        { fail "Missing release archive or checksum"; return 1; }
    IFS= read -r line < "$checksum" ||
        { fail "Checksum must be a complete newline-terminated record"; return 1; }
    bytes=$(LC_ALL=C wc -c < "$checksum") ||
        { fail "Cannot read checksum"; return 1; }
    [[ $bytes -eq $((${#line} + 1)) &&
        $line =~ ^([0-9a-f]{64})\ \ (.+)$ &&
        ${BASH_REMATCH[2]} == "$expected" ]] ||
        { fail "Malformed checksum or wrong archive basename"; return 1; }
    local expected_digest=${BASH_REMATCH[1]}
    digest=$(openssl dgst -sha256 "$archive") ||
        { fail "Cannot compute release checksum"; return 1; }
    digest=${digest##* }
    [[ $digest =~ ^[0-9a-f]{64}$ && $digest == "$expected_digest" ]] ||
        { fail "Release checksum mismatch"; return 1; }
}

extract_release() (
    local archive=$1 staging=$2 name detail type item allowed seen='|'
    [[ -d $staging && ! -e $staging/root && ! -L $staging/root ]] ||
        { fail "Extraction staging directory is not empty"; return 1; }
    vtar --list --gzip --absolute-names --quoting-style=escape \
        --file "$archive" > "$staging/archive.names" ||
        { fail "Archive name listing failed"; return 1; }
    vtar --list --verbose --gzip --absolute-names --numeric-owner \
        --quoting-style=escape --file "$archive" > "$staging/archive.types" ||
        { fail "Archive type listing failed"; return 1; }
    exec 3< "$staging/archive.types" ||
        { fail "Cannot read archive types"; return 1; }
    while IFS= read -r name; do
        IFS= read -r detail <&3 ||
            { fail "Incomplete archive type listing"; return 1; }
        type=${detail:0:1}
        allowed=0
        case $type in
            -)
                for item in "${RELEASE_FILES[@]}"; do
                    if [[ $name == "$item" ]]; then allowed=1; break; fi
                done
                [[ $seen != *"|$name|"* ]] ||
                    { fail "Duplicate archive file: $name"; return 1; }
                seen="${seen}${name}|"
                ;;
            d)
                for item in "${RELEASE_DIRS[@]}"; do
                    if [[ $name == "$item" ]]; then allowed=1; break; fi
                done
                ;;
            *) fail "Unsupported archive entry type"; return 1 ;;
        esac
        [[ $allowed == 1 ]] ||
            { fail "Unexpected archive member: $name"; return 1; }
    done < "$staging/archive.names"
    if IFS= read -r detail <&3; then
        fail "Inconsistent archive listings"; return 1
    fi
    exec 3<&-
    for item in "${RELEASE_FILES[@]}"; do
        [[ $seen == *"|$item|"* ]] ||
            { fail "Archive is missing $item"; return 1; }
    done
    vtar --extract --gzip --file "$archive" --directory "$staging" \
        --no-same-owner --no-same-permissions ||
        { fail "Archive extraction failed"; return 1; }
    for item in "${RELEASE_DIRS[@]}"; do
        [[ -d $staging/$item && ! -L $staging/${item%/} ]] ||
            { fail "Invalid staged directory: $item"; return 1; }
        chown 0:0 "$staging/$item" && chmod 0755 "$staging/$item" ||
            { fail "Cannot set staged directory ownership/mode"; return 1; }
    done
    for item in "${RELEASE_FILES[@]}"; do
        [[ -f $staging/$item && ! -L $staging/$item ]] ||
            { fail "Invalid staged file: $item"; return 1; }
        local mode=0755
        [[ $item != *.xml ]] || mode=0644
        chown 0:0 "$staging/$item" && chmod "$mode" "$staging/$item" ||
            { fail "Cannot set staged file ownership/mode"; return 1; }
    done
)

# ls -n is available on SmartOS as well as the isolated Linux test hosts.
# Reject ACL-marked files too: mode bits alone cannot establish their safety.
safe_owner_mode() {
    local metadata permissions links owner group remainder
    metadata=$(LC_ALL=C ls -ldn -- "$1") ||
        { fail "Cannot inspect ownership: $1"; return 1; }
    read -r permissions links owner group remainder <<< "$metadata"
    [[ $owner == 0 ]] ||
        { fail "Path is not root-owned: $1"; return 1; }
    if [[ $2 == directory ]]; then
        [[ ${#permissions} -eq 10 && ${permissions:0:1} == d &&
            ${permissions:5:1} != w && ${permissions:8:1} != w ]] ||
            { fail "Unsafe directory permissions: $1"; return 1; }
    else
        [[ $permissions == -rw------- || $permissions == -r-------- ]] ||
            { fail "Unsafe credential permissions: $1"; return 1; }
    fi
}

ensure_directory() {
    local root=$1 relative=$2 mode=$3 secure=${4:-no} part path=${1%/}
    local -a parts
    IFS=/ read -r -a parts <<< "$relative"
    for part in "${parts[@]}"; do
        path=$path/$part
        [[ ! -L $path ]] ||
            { fail "Refusing symlink directory: $path"; return 1; }
        if [[ ! -e $path ]]; then
            mkdir -m "$mode" -- "$path" ||
                { fail "Cannot create directory: $path"; return 1; }
            chown 0:0 "$path" ||
                { fail "Cannot own directory: $path"; return 1; }
        fi
        [[ -d $path ]] ||
            { fail "Not a directory: $path"; return 1; }
        if [[ $secure == yes ]]; then
            safe_owner_mode "$path" directory || return 1
        fi
    done
}

validate_executor_credential() (
    # The subshell restores the caller's tracing state without exposing token.
    set +x
    local token_file=$1 token bytes newline=0
    [[ ! -L $token_file && -f $token_file ]] ||
        { fail "Credential must be a regular, non-symlink file"; return 1; }
    safe_owner_mode "$token_file" credential || return 1
    token=
    if IFS= read -r token < "$token_file"; then newline=1; fi
    bytes=$(LC_ALL=C wc -c < "$token_file") ||
        { fail "Cannot inspect executor credential"; return 1; }
    [[ $token =~ ^[0-9a-f]{64}$ && $bytes -eq $((64 + newline)) ]] ||
        { fail "Malformed executor credential"; return 1; }
)

provision_executor_credential() (
    set +x
    umask 077
    local root=$1 directory=${1%/}/usbkey/tls token_file temporary=
    token_file=$directory/smartos_ui_executor.token
    ensure_directory "$root" usbkey/tls 0700 yes || return 1
    if [[ -e $token_file || -L $token_file ]]; then
        validate_executor_credential "$token_file"
        return $?
    fi
    temporary=$(mktemp "$directory/.executor-token.XXXXXX") ||
        { fail "Cannot stage executor credential"; return 1; }
    trap 'status=$?; if [[ -n $temporary ]]; then rm -f -- "$temporary" || status=1; fi; exit "$status"' EXIT
    trap 'exit 1' HUP INT TERM
    openssl rand -hex 32 > "$temporary" ||
        { fail "Cannot generate executor credential"; return 1; }
    chown 0:0 "$temporary" && chmod 0600 "$temporary" ||
        { fail "Cannot protect executor credential"; return 1; }
    validate_executor_credential "$temporary" || return 1
    mv -f -- "$temporary" "$token_file" ||
        { fail "Cannot install executor credential"; return 1; }
    temporary=
)

ensure_tls() (
    umask 077
    local root=$1 directory=${1%/}/usbkey/tls cert key temporary=
    cert=$directory/smartos_ui_cert.pem
    key=$directory/smartos_ui_key.pem
    ensure_directory "$root" usbkey/tls 0700 yes || return 1
    local file
    for file in "$cert" "$key"; do
        if [[ -e $file || -L $file ]]; then
            [[ -f $file && ! -L $file ]] ||
                { fail "TLS material must be regular files"; return 1; }
        fi
    done
    [[ ! -f $cert || ! -f $key ]] || return 0
    temporary=$(mktemp -d "$directory/.tls.XXXXXX") ||
        { fail "Cannot stage TLS material"; return 1; }
    trap 'status=$?; rm -rf -- "$temporary" || status=1; exit "$status"' EXIT
    trap 'exit 1' HUP INT TERM
    openssl req -x509 -nodes -subj '/CN=*' -newkey rsa:4096 \
        -sha256 -days 365 -keyout "$temporary/key" -out "$temporary/cert" ||
        { fail "TLS certificate generation failed"; return 1; }
    chown 0:0 "$temporary/key" "$temporary/cert" &&
        chmod 0600 "$temporary/key" && chmod 0644 "$temporary/cert" ||
        { fail "Cannot protect TLS material"; return 1; }
    mv -f -- "$temporary/key" "$key" &&
        mv -f -- "$temporary/cert" "$cert" ||
        { fail "Cannot install TLS material"; return 1; }
)

ensure_logs() {
    local root=$1 file owner
    ensure_directory "$root" var/log 0755 || return 1
    for file in smartos_ui.log smartos_ui_executor.log; do
        local path=${root%/}/var/log/$file
        [[ ! -L $path && ( ! -e $path || -f $path ) ]] ||
            { fail "Log must be a regular file: $path"; return 1; }
        if [[ ! -e $path ]]; then
            (umask 077; set -o noclobber; : > "$path") ||
                { fail "Cannot create log: $path"; return 1; }
        fi
        owner=0
        [[ $file != smartos_ui.log ]] || owner=nobody
        chown "$owner":0 "$path" && chmod 0600 "$path" ||
            { fail "Cannot protect log: $path"; return 1; }
    done
}

atomic_install_file() (
    local source=$1 destination=$2 mode=$3 directory temporary=
    directory=${destination%/*}
    [[ ! -L $destination && ( ! -e $destination || -f $destination ) ]] ||
        { fail "Invalid installation destination: $destination"; return 1; }
    temporary=$(mktemp "$directory/.uiadm.XXXXXX") ||
        { fail "Cannot stage destination: $destination"; return 1; }
    trap 'status=$?; if [[ -n $temporary ]]; then rm -f -- "$temporary" || status=1; fi; exit "$status"' EXIT
    trap 'exit 1' HUP INT TERM
    cp -- "$source" "$temporary" && chown 0:0 "$temporary" &&
        chmod "$mode" "$temporary" ||
        { fail "Cannot prepare destination: $destination"; return 1; }
    mv -f -- "$temporary" "$destination" ||
        { fail "Cannot replace destination: $destination"; return 1; }
    temporary=
)

apply_release() {
    local staging=$1 root=$2 item relative mode
    for item in "${RELEASE_FILES[@]}"; do
        relative=${item#root/}
        ensure_directory "$root" "${relative%/*}" 0755 || return 1
        mode=0755
        [[ $item != *.xml ]] || mode=0644
        atomic_install_file "$staging/$item" "${root%/}/$relative" "$mode" ||
            return 1
    done
}

service_diagnostics() {
    # This is an already-failing path; diagnostics are best effort and bounded.
    svcs -xv "$1" 2>&1 | head -c 8192 >&2 || :
}

wait_service_online() {
    local fmri=$1 timeout=$2 state deadline
    [[ $timeout =~ ^[0-9]+$ && $timeout -le 30 ]] ||
        { fail "Service timeout must be between 0 and 30 seconds"; return 1; }
    deadline=$((SECONDS + timeout))
    while :; do
        if state=$(svcs -H -o state "$fmri" 2>/dev/null); then
            read -r state <<< "$state"
            case $state in
                online) return 0 ;;
                maintenance|degraded)
                    service_diagnostics "$fmri"
                    fail "Service entered $state: $fmri"; return 1 ;;
            esac
        fi
        if [[ $SECONDS -ge $deadline ]]; then
            service_diagnostics "$fmri"
            fail "Service readiness timed out: $fmri"; return 1
        fi
        sleep 1 || { fail "Service wait interrupted"; return 1; }
    done
}

stop_services() {
    local fmri
    for fmri in "$UI_FMRI" "$EXECUTOR_FMRI"; do
        if svcs -H -o state "$fmri" >/dev/null 2>&1; then
            vsvcadm disable -s "$fmri" ||
                { fail "Service disable failed: $fmri"; return 1; }
        fi
    done
}

install_services() {
    local fmri manifest
    for fmri in "$EXECUTOR_FMRI" "$UI_FMRI"; do
        manifest=$EXECUTOR_MANIFEST
        [[ $fmri != "$UI_FMRI" ]] || manifest=$UI_MANIFEST
        vsvccfg import "$manifest" ||
            { fail "Service import failed: $fmri"; return 1; }
        vsvcadm enable "$fmri" ||
            { fail "Service enable failed: $fmri"; return 1; }
        vsvcadm restart "$fmri" ||
            { fail "Service restart failed: $fmri"; return 1; }
        wait_service_online "$fmri" 30 || return 1
    done
}

probe_executor_ready() (
    set +x
    umask 077
    local root=$1 url=$2 token config= status token_file
    token_file=${root%/}/usbkey/tls/smartos_ui_executor.token
    validate_executor_credential "$token_file" || return 1
    token=
    IFS= read -r token < "$token_file" || [[ -n $token ]] ||
        { fail "Cannot read readiness credential"; return 1; }
    config=$(mktemp "${TMPDIR:-/var/tmp}/uiadm-curl.XXXXXX") ||
        { fail "Cannot stage authenticated readiness probe"; return 1; }
    trap 'result=$?; rm -f -- "$config" || result=1; exit "$result"' EXIT
    trap 'exit 1' HUP INT TERM
    chmod 0600 "$config" && chown 0:0 "$config" ||
        { fail "Cannot protect readiness config"; return 1; }
    printf 'header = "Authorization: Bearer %s"\n' "$token" > "$config" ||
        { fail "Cannot write readiness config"; return 1; }
    unset token
    status=$(curl --config "$config" --fail --show-error --silent \
        --noproxy '*' --proto '=http' --connect-timeout 2 --max-time 5 \
        --output /dev/null --write-out '%{http_code}' "$url") ||
        { fail "Authenticated executor readiness failed"; return 1; }
    [[ $status == 200 ]] ||
        { fail "Unexpected executor readiness status"; return 1; }
)

probe_ui_ready() (
    umask 077
    local root=$1 url=$2 temporary pin status
    temporary=$(mktemp -d "${TMPDIR:-/var/tmp}/uiadm-readiness.XXXXXX") ||
        { fail "Cannot stage UI readiness probe"; return 1; }
    trap 'result=$?; rm -rf -- "$temporary" || result=1; exit "$result"' EXIT
    trap 'exit 1' HUP INT TERM
    openssl x509 -in "${root%/}/usbkey/tls/smartos_ui_cert.pem" \
        -pubkey -noout > "$temporary/public.pem" ||
        { fail "Cannot read installed TLS certificate"; return 1; }
    openssl pkey -pubin -in "$temporary/public.pem" -outform DER \
        > "$temporary/public.der" ||
        { fail "Cannot encode readiness public key"; return 1; }
    openssl dgst -sha256 -binary "$temporary/public.der" \
        > "$temporary/digest" ||
        { fail "Cannot hash readiness public key"; return 1; }
    pin=$(openssl base64 -A -in "$temporary/digest") ||
        { fail "Cannot encode readiness pin"; return 1; }
    # Only this local probe may bypass CA/hostname validation. Its exact public
    # key is pinned, including for the historical wildcard self-signed cert.
    status=$(curl --fail --show-error --silent --insecure \
        --pinnedpubkey "sha256//$pin" --noproxy '*' --proto '=https' \
        --connect-timeout 2 --max-time 5 --output "$temporary/response" \
        --write-out '%{http_code}' "$url") ||
        { fail "Pinned UI readiness failed"; return 1; }
    [[ $status == 200 ]] ||
        { fail "Unexpected UI readiness status"; return 1; }
    json -f "$temporary/response" -e \
        'if (this.executor !== true || this.vminfod !== true) { throw new Error("backends not ready"); }' \
        >/dev/null ||
        { fail "UI backends are not both healthy"; return 1; }
)

wait_install_ready() {
    probe_executor_ready "$1" http://127.0.0.1:8881/ping || return 1
    probe_ui_ready "$1" https://127.0.0.1:4443/ping || return 1
}

install() (
    umask 077
    local branch=master version root staging= option
    local OPTIND=1
    while getopts 'b:' option; do
        case $option in b) branch=$OPTARG ;; *) usage; return 1 ;; esac
    done
    shift $((OPTIND - 1))
    [[ $# -ge 1 && $# -le 2 ]] || { usage; return 1; }
    root=$(normalize_root "${2-/}") || return 1
    version=$(resolve_version "$1" "$branch") || return 1
    staging=$(mktemp -d "${TMPDIR:-/var/tmp}/smartos-ui-install.XXXXXX") ||
        { fail "Cannot create private installation staging"; return 1; }
    trap 'status=$?; if [[ -n $staging ]]; then rm -rf -- "$staging" || status=1; fi; exit "$status"' EXIT
    trap 'exit 1' HUP INT TERM
    chown 0:0 "$staging" && chmod 0700 "$staging" ||
        { fail "Cannot protect installation staging"; return 1; }
    download_release "$version" "$staging" || return 1
    local basename=smartos-ui-${version}.tar.gz
    verify_release "$staging/$basename" "$staging/$basename.sha256" \
        "$basename" || return 1
    extract_release "$staging/$basename" "$staging" || return 1
    # No installed file or service is touched until all archive checks pass.
    provision_executor_credential "$root" || return 1
    ensure_tls "$root" || return 1
    ensure_logs "$root" || return 1
    if [[ $root == / ]]; then stop_services || return 1; fi
    apply_release "$staging" "$root" ||
        { fail "Release application failed; installation may be partial"; return 1; }
    if [[ $root == / ]]; then
        install_services || return 1
        wait_install_ready "$root" || return 1
    fi
    rm -rf -- "$staging" ||
        { fail "Cannot remove installation staging"; return 1; }
    staging=
    if [[ $root == / ]]; then
        printf 'Service running at https://127.0.0.1:4443 (SSH tunnel required)\n'
    else
        printf 'Release %s installed in %s (services not activated)\n' "$version" "$root"
    fi
)

remove_services() {
    local fmri
    for fmri in "$UI_FMRI" "$EXECUTOR_FMRI"; do
        if svcs -H -o state "$fmri" >/dev/null 2>&1; then
            vsvcadm disable -s "$fmri" ||
                { fail "Service disable failed: $fmri"; return 1; }
            vsvccfg delete -f "$fmri" ||
                { fail "Service delete failed: $fmri"; return 1; }
        fi
    done
}

remove() {
    [[ $# -eq 0 ]] || { usage; return 1; }
    remove_services || return 1
    rm -rf -- "$INSTALL_PREFIX" ||
        { fail "Cannot remove installed UI"; return 1; }
    rm -f -- "$EXECUTOR_MANIFEST" "$UI_MANIFEST" ||
        { fail "Cannot remove service manifests"; return 1; }
    # TLS identity, executor credential, and existing logs survive removal.
}

info() {
    [[ $# -eq 0 ]] || { usage; return 1; }
    local ui=$INSTALL_PREFIX/bin/ui version stamp
    if [[ -f $ui ]]; then
        version=$("$ui" version) ||
            { fail "Cannot read installed version"; return 1; }
        stamp=$("$ui" stamp) ||
            { fail "Cannot read installed stamp"; return 1; }
        printf 'Version: %s %s\nURL: https://127.0.0.1:4443 (SSH tunnel required)\n' \
            "$version" "$stamp"
    else
        printf 'Not currently installed.\n'
    fi
}

get_avail_versions() {
    local branch=$1 listing names name stamp= marker= ui=$INSTALL_PREFIX/bin/ui
    valid_component "$branch" || return 1
    if [[ -f $ui ]]; then
        stamp=$("$ui" stamp) ||
            { fail "Cannot read installed stamp"; return 1; }
        valid_component "$stamp" || return 1
        marker="&marker=$stamp"
    fi
    listing=$(vcurl "${URL_PREFIX}/?limit=1000$marker") ||
        { fail "Cannot download available release list"; return 1; }
    names=$(printf '%s\n' "$listing" | json -ga name) ||
        { fail "Cannot parse available release list"; return 1; }
    while IFS= read -r name; do
        if [[ $name == *"$branch"* && $name != *latest* &&
            ( -z $stamp || $name != *"$stamp"* ) ]]; then
            printf '%s\n' "$name"
        fi
    done <<< "$names"
    return 0
}

main() {
    local platform zone uid boot command option branch=master
    VERBOSE=0
    if [[ -n ${TRACE:-} ]]; then
        PS4='+ ${BASH_SOURCE}:${LINENO}: ${FUNCNAME[0]:-main}: '
        if [[ -n ${TRACE_LOG:-} ]]; then
            exec 4>>"$TRACE_LOG" ||
                { fail "Cannot open trace log"; return 1; }
            BASH_XTRACEFD=4
        elif [[ -n ${TRACE_FD:-} ]]; then
            BASH_XTRACEFD=$TRACE_FD
        fi
        set -x
    fi
    platform=$(uname -s) || { fail "Cannot identify platform"; return 1; }
    [[ $platform == SunOS ]] ||
        { fail "Must run uiadm on SmartOS"; return 1; }
    zone=$(zonename) || { fail "Cannot identify zone"; return 1; }
    [[ $zone == global ]] ||
        { fail "Must run uiadm in the global zone"; return 1; }
    uid=$(id -u) || { fail "Cannot identify current user"; return 1; }
    [[ $uid == 0 ]] || { fail "Must run uiadm as root"; return 1; }
    boot=$(bootparams) || { fail "Cannot read boot parameters"; return 1; }
    [[ $boot == *smartos=* ]] ||
        { fail "Must run on stand-alone SmartOS"; return 1; }
    local OPTIND=1
    while getopts 'v' option; do
        case $option in v) VERBOSE=1 ;; *) usage; return 1 ;; esac
    done
    shift $((OPTIND - 1))
    [[ $# -gt 0 ]] || { usage; return 1; }
    command=$1
    shift
    case $command in
        install) install "$@" ;;
        info) info "$@" ;;
        remove) remove "$@" ;;
        avail)
            OPTIND=1
            while getopts 'b:' option; do
                case $option in b) branch=$OPTARG ;; *) usage; return 1 ;; esac
            done
            shift $((OPTIND - 1))
            [[ $# -eq 0 ]] || { usage; return 1; }
            get_avail_versions "$branch"
            ;;
        *) usage; return 1 ;;
    esac
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    main "$@"
    exit $?
fi
