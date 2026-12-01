#!/bin/bash
#
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at http://mozilla.org/MPL/2.0/.
#

#
# Copyright 2026 MNX Cloud, Inc.
#

set -euo pipefail
umask 077

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
cd "$ROOT"

if [[ ${DEV_FIXTURE_DIR+x} ]]; then
  if [[ "$DEV_FIXTURE_DIR" != /* || ! -d "$DEV_FIXTURE_DIR" ]]; then
    echo "DEV_FIXTURE_DIR must be an absolute existing directory" >&2
    exit 1
  fi
  FIXTURE_DIR=$DEV_FIXTURE_DIR
else
  FIXTURE_DIR=$ROOT/test
fi
if [[ ! -d "$FIXTURE_DIR/mock" || ! -d "$FIXTURE_DIR/data" ]]; then
  echo "Development fixtures must contain mock/ and data/: $FIXTURE_DIR" >&2
  exit 1
fi

for command in node openssl curl tail; do
  command -v "$command" >/dev/null || {
    echo "Required development command not found: $command" >&2
    exit 1
  }
done
for executable in "$ROOT/target/debug/smartos_ui_executor" \
  "$ROOT/target/debug/smartos_ui" "$FIXTURE_DIR/mock/vminfod" \
  "$ROOT/ui/assets/node_modules/.bin/bunyan"; do
  if [[ ! -x "$executable" ]]; then
    echo "Required development executable not found: $executable (run make debug)" >&2
    exit 1
  fi
done

child_pids=()
child_names=()
RUNTIME_DIR=

cleanup() {
  local status=$? pid pending deadline
  trap - EXIT INT TERM
  for pid in "${child_pids[@]}"; do
    kill -TERM "$pid" 2>/dev/null || :
  done
  deadline=$((SECONDS + 2))
  while (( SECONDS < deadline )); do
    pending=0
    for pid in "${child_pids[@]}"; do
      if kill -0 "$pid" 2>/dev/null; then pending=1; fi
    done
    if (( pending == 0 )); then break; fi
    sleep 0.1
  done
  for pid in "${child_pids[@]}"; do
    if kill -0 "$pid" 2>/dev/null; then
      kill -KILL "$pid" 2>/dev/null || :
    fi
    wait "$pid" 2>/dev/null || :
  done
  if [[ -n "$RUNTIME_DIR" ]]; then rm -rf -- "$RUNTIME_DIR"; fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

LOG_DIR=$(mktemp -d "${TMPDIR:-/tmp}/smartos-ui-logs.XXXXXX")
echo "Development logs (retained after exit): $LOG_DIR"
RUNTIME_DIR=$(mktemp -d "${TMPDIR:-/tmp}/smartos-ui-runtime.XXXXXX")

export RUST_BACKTRACE=full
export EXEC_BIND_ADDRESS=${EXEC_BIND_ADDRESS:-127.0.0.1:8881}
export UI_BIND_HTTPS_ADDRESS=${UI_BIND_HTTPS_ADDRESS:-127.0.0.1:4443}
export UI_BIND_HTTP_ADDRESS=${UI_BIND_HTTP_ADDRESS:-127.0.0.1:8880}
export VMINFO_BIND_ADDRESS=${VMINFO_BIND_ADDRESS:-127.0.0.1:9090}
export CERT_FILE=${CERT_FILE:-$RUNTIME_DIR/cert.pem}
export KEY_FILE=${KEY_FILE:-$RUNTIME_DIR/key.pem}
export EXEC_AUTH_FILE=$RUNTIME_DIR/executor.token

# Do not expose the credential even when the launcher is invoked with bash -x.
set +x
openssl rand -hex 32 > "$EXEC_AUTH_FILE" || {
  echo "Failed to generate development executor credential" >&2
  exit 1
}
IFS= read -r executor_token < "$EXEC_AUTH_FILE"
printf 'header = "Authorization: Bearer %s"\n' "$executor_token" > "$RUNTIME_DIR/curl.conf"
unset executor_token

if [[ ! -f "$CERT_FILE" || ! -f "$KEY_FILE" ]]; then
  echo "Generating development TLS certificate"
  if ! openssl req -x509 -nodes -subj '/CN=*' \
    -newkey rsa:4096 -sha256 -days 365 \
    -keyout "$KEY_FILE" -out "$CERT_FILE" > "$LOG_DIR/tls.log" 2>&1; then
    echo "TLS generation failed; see $LOG_DIR/tls.log" >&2
    exit 1
  fi
fi

touch "$LOG_DIR/vminfod.log" "$LOG_DIR/executor.log" "$LOG_DIR/ui.log"
mkfifo "$RUNTIME_DIR/logs.pipe"

(
  cd "$FIXTURE_DIR/mock"
  exec ./vminfod
) >> "$LOG_DIR/vminfod.log" 2>&1 &
child_pids+=("$!")
child_names+=("vminfod")

LOG_FILE="$LOG_DIR/executor.log" \
  SHADOW_PATH="$FIXTURE_DIR/data/shadow" \
  GZ_CONFIG_PATH="$FIXTURE_DIR/data/config" \
  PATH="$FIXTURE_DIR/mock:$PATH" \
  "$ROOT/target/debug/smartos_ui_executor" >> "$LOG_DIR/executor.log" 2>&1 &
child_pids+=("$!")
child_names+=("executor")

LOG_FILE="$LOG_DIR/ui.log" \
  "$ROOT/target/debug/smartos_ui" >> "$LOG_DIR/ui.log" 2>&1 &
child_pids+=("$!")
child_names+=("UI")

# Keep both sides of log processing as individually owned, reapable children.
tail -n +1 -f "$LOG_DIR/vminfod.log" "$LOG_DIR/executor.log" "$LOG_DIR/ui.log" \
  > "$RUNTIME_DIR/logs.pipe" 2> "$LOG_DIR/tail.log" &
child_pids+=("$!")
child_names+=("tail")
"$ROOT/ui/assets/node_modules/.bin/bunyan" < "$RUNTIME_DIR/logs.pipe" \
  2> "$LOG_DIR/bunyan.log" &
child_pids+=("$!")
child_names+=("Bunyan")

check_children() {
  local index pid status
  for index in "${!child_pids[@]}"; do
    pid=${child_pids[$index]}
    if ! kill -0 "$pid" 2>/dev/null; then
      status=0
      wait "$pid" || status=$?
      unset 'child_pids[index]'
      echo "${child_names[$index]} exited unexpectedly (status $status); logs: $LOG_DIR" >&2
      return 1
    fi
  done
}

# Each request is bounded, and both endpoints must become ready within one
# shared startup window. The UI ping checks executor and vminfod connectivity.
deadline=$((SECONDS + 15))
executor_ready=0
ui_ready=0
while (( SECONDS < deadline )); do
  check_children
  if (( executor_ready == 0 )); then
    if curl --silent --show-error --fail --noproxy '*' \
      --connect-timeout 1 --max-time 1 --config "$RUNTIME_DIR/curl.conf" \
      "http://$EXEC_BIND_ADDRESS/ping" > /dev/null 2> "$LOG_DIR/readiness.log"; then
      executor_ready=1
    fi
  fi
  check_children
  if (( SECONDS >= deadline )); then break; fi
  if (( ui_ready == 0 )); then
    # This is only the private development server's self-signed TLS probe.
    if curl --silent --show-error --fail --insecure --noproxy '*' \
      --connect-timeout 1 --max-time 1 \
      "https://$UI_BIND_HTTPS_ADDRESS/ping" > "$RUNTIME_DIR/ui-ping.json" \
      2> "$LOG_DIR/readiness.log" &&
      node -e 'const p = JSON.parse(require("node:fs").readFileSync(process.argv[1])); process.exit(p.executor === true && p.vminfod === true ? 0 : 1)' \
        "$RUNTIME_DIR/ui-ping.json" 2>> "$LOG_DIR/readiness.log"; then
      ui_ready=1
    fi
  fi
  check_children
  if (( executor_ready && ui_ready && SECONDS < deadline )); then break; fi
  sleep 0.1
done
if (( executor_ready == 0 || ui_ready == 0 || SECONDS >= deadline )); then
  echo "Development services did not become ready within 15 seconds; logs: $LOG_DIR" >&2
  exit 1
fi

echo "Development services ready: https://$UI_BIND_HTTPS_ADDRESS"
while :; do
  check_children
  sleep 0.1
done