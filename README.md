<!--
    This Source Code Form is subject to the terms of the Mozilla Public
    License, v. 2.0. If a copy of the MPL was not distributed with this
    file, You can obtain one at http://mozilla.org/MPL/2.0/.
-->

<!--
    Copyright 2026 MNX Cloud, Inc.
-->

# SmartOS UI

This repository is part of the Triton project. See the [contribution
guidelines](https://github.com/TritonDataCenter/triton/blob/master/CONTRIBUTING.md)
and general documentation at the main
[Triton project](https://github.com/TritonDataCenter/triton) page.

## Overview

This project aims to provide a user-friendly web interface for a single SmartOS
installation.

### Installation

The UI can be selected when installing SmartOS or by using the `uiadm` utility.

`uiadm install [-b BRANCH] VERSION [ROOT]` requires a release archive and matching
SHA-256 sidecar from the trusted HTTPS publisher. Older releases without a
sidecar are rejected. An alternate root must be an existing absolute directory;
alternate-root installations do not activate host SMF services.

The installer preserves logs, TLS identity, and the executor credential across
updates. Both services read `/usbkey/tls/smartos_ui_executor.token` (override with
`EXEC_AUTH_FILE`), a private 64-character lowercase hexadecimal token file.
Rotate it by replacing the file as root with mode 0600, then restarting both
services. Executor HTTP must remain on a numeric loopback address; every
executor endpoint requires its bearer credential. Deploy the updated UI and
executor together.

### Accessing the interface

Both UI listeners bind only to IPv4 loopback (`127.0.0.1:8880` for HTTP and
`127.0.0.1:4443` for HTTPS). Remote access requires an SSH tunnel:

```sh
ssh -N -L 19443:127.0.0.1:4443 root@SMARTOS_HOST
```

Open [https://127.0.0.1:19443](https://127.0.0.1:19443), accept the self-signed
certificate warning, and sign in as `root` with the host's root password.

Login submissions are limited to ten per remote IP and 100 globally per minute,
including successful submissions. Forwarded-address headers do not bypass this
limit.

Provisioning forms reuse image and NIC-tag inventory for `EXEC_CACHE` seconds
(default 300); nonpositive values disable this UI cache. Successful image
deletion/import invalidates it. Other UI inventory views continue fetching
normally.

### Storage and instance controls

**Storage** shows imported pool health, exact byte capacity, device/scan/error
diagnostics, and filesystem/volume accounting. Refresh is read-only. Dataset
usage includes descendants: parent/child rows overlap and must not be summed.
Quota, volume capacity, reservations and actual ZFS-accounted usage are distinct;
host accounting does not report free space inside an HVM guest. Associations
show observed VM dataset/disk paths; unmapped datasets remain visible. Missing
properties and failed reads are shown as unavailable, not zero.

On an instance, **Reboot** requests graceful shutdown/restart and reports the
observed native state, not application readiness. Shutdown may force a halt
after its native timeout; the UI does not retry with forced reboot.

**Settings** uses a before/after preview and rejects a stale VM configuration or
state. Only changed fields are sent to native validation and update:

- Alias and autoboot; alias is not the guest hostname.
- CPU cap in percent of one CPU (100 = one CPU; 0 = unlimited) and CPU shares as
  relative contention weight, not a CPU reservation.
- OS-zone physical/locked/swap memory limits in MiB and zone filesystem quota in
  GiB. Memory limits are live and reductions can disrupt workloads. Quota can
  only grow or become unlimited (0); an unlimited quota cannot be made finite.
- Bhyve/KVM guest RAM in MiB and integer vCPU count, only while stopped.
  Saving does not start/reboot the VM; use the normal Start action separately.

Successful updates re-read native configuration. An uncertain update or failed
readback requires inspection before retrying. Conflicting operations on the same
VM through this executor are rejected; direct administrator `vmadm` operations
can still race. Native validation does not establish spare host capacity or
successful guest/application activation.

## Development

The project consists of three workspaces:

- ui: Serves the web interface.
- executor: Executes programs such as [imgadm][imgadm] and [vmadm][vmadm] on
  behalf of the web interface.
- shared: Contains structs and functions used by both the ui and executor.

Initialize build prerequisites explicitly:

```sh
git submodule update --init deps/eng
```

Use Rust 1.75.0 with rustfmt/Clippy and Node 22.23.5 with its bundled npm 10.9.9.
Put the pinned Node distribution's `bin` directory on `PATH`; `make nodejs`
checks versions without installing packages. `make assets` installs the locked
asset packages using `npm ci`. `make check` never fixes formatting; use `make fmt`
and `make fmt-js` explicitly to apply fixes.

### Running in environments other than the Global Zone

Some mock data and scripts exist in the `test` directory. `make devrun` launches
the executor, UI, and mock vminfod services with a temporary private credential.
The launcher prints its private log directory and retains those logs after exit.
To use isolated fixtures, set `DEV_FIXTURE_DIR` to an absolute existing directory
containing copies of `mock/` and `data/`; the launcher never resets that directory.

Login at [https://localhost:4443](https://localhost:4443) using user "root" and
password "root".

For browser regressions, use
`DEV_FIXTURE_DIR="$(node test/browser-fixture.cjs)" make devrun`, log in, then load
`test/browser-regressions.js` in that local page and call
`await window.runSmartosUiRegressions()`. The fixture helper creates an isolated,
offline inventory; it does not reset repository data.

### Focused feature checks

`make test-features` runs the storage, settings, reboot and executor-security
regressions plus isolated native-command mocks, without the whole test suite.
The normal `make test` also includes the settings mock regressions.

For browser settings checks, start a fresh isolated fixture with
`DEV_FIXTURE_DIR="$(node test/settings/browser-fixture.cjs)" make devrun`.
Log in, load `test/settings/browser-regressions.js`, then call
`await window.runSmartosSettingsRegressions()`. The fixture includes stopped
bhyve/KVM guests for manual RAM/vCPU preview/apply and running-state checks.
Run fixture scripts only against the isolated local development UI.

Native deployment acceptance requires a disposable SmartOS global zone and
disposable guests for each supported brand: inspect actual storage accounting,
exercise reboot, preview/apply settings, verify stale-edit and quota-reduction
rejection, and verify HVM resource activation after an explicit start. Linux
mocks and native `vmadm validate` alone do not certify those mutation/activation
semantics, host capacity, privilege dropping or SMF deployment. Never use an
existing workload for destructive acceptance checks.

[imgadm]: https://smartos.org/man/8/imgadm
[vmadm]: https://smartos.org/man/8/vmadm

