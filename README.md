# MultiHost Monitor

MultiHost Monitor is a compact Ubuntu desktop dashboard for observing CPU, memory,
network, and disk activity on up to ten Linux hosts, including this computer.
History is kept only in memory and starts empty on every application launch.
The first launch contains only the local computer; no example remote hosts are
created. Legacy placeholder hosts from the original UI prototype are removed by a
one-time exact-match migration without touching real saved hosts.

## Collection model

Local metrics are read directly. Remote metrics use one long-lived process from the
system OpenSSH client per host. The remote side runs an unprivileged `/bin/sh` loop
and reads only:

- `/proc/stat`;
- `/proc/meminfo`;
- `/proc/net/dev`;
- `/proc/diskstats`.

When OpenZFS is present, `/proc/spl/kstat/zfs/arcstats` is also read optionally.
Its current ARC `size` is included in the memory cache layer by default and shown as
a separate breakdown in memory details. A per-host checkbox can disable that
classification. The host remains fully supported when `arcstats` is absent.

No agent is installed, no `sudo` access is needed, and the collector does not write
anything on the remote host. Counter deltas and rates are computed locally. The
automatic network and disk choices prefer the active non-loopback interface and
active whole-disk device; both can be overridden in the corresponding detail view.

Because the application starts the system `ssh` executable without replacing its
configuration, normal OpenSSH behavior remains available: user and system config,
`Include`/`Match`, aliases, `ProxyJump`/`ProxyCommand`, `IdentityFile`, ssh-agent,
known-hosts policy, and hardware-backed keys supported by the installed OpenSSH.

## Authentication and host validation

Saved hosts are tried automatically in noninteractive mode at startup. If OpenSSH
needs input, the host becomes **Authentication required** and no dialog is opened.
Click that status to start one interactive attempt. Host-key confirmation, password,
key-passphrase, and keyboard-interactive prompts are relayed through one reusable
application window.

During startup the private askpass bridge may read an already-unlocked remembered
secret, but it never asks Secret Service to unlock and returns an empty response for
every unresolved prompt. A separately configured ssh-agent, `ProxyCommand`, or
hardware-token middleware remains an external process and can display its own UI;
the monitor cannot suppress that UI without also disabling the requested system
OpenSSH behavior. The monitor itself never opens an authentication window at startup.

An optional identity-file path and username override can be supplied while adding or
authenticating a host. The **Remember** option calls `secret-tool`, which stores the
value through Linux Secret Service/GNOME Keyring. Secrets are never serialized into
the eframe configuration. If `secret-tool` or an unlocked Secret Service is not
available, the connection still succeeds but remembering reports an error and no
plaintext fallback is used.

The add-host window offers `localhost`, manual configuration, and concrete aliases
declared by `Host` entries in `~/.ssh/config`. `Include` files and glob patterns are
followed recursively; wildcard-only host patterns are omitted because they are not
directly selectable destinations. Selecting an alias keeps the alias itself as the
SSH target, so OpenSSH resolves all matching options normally.

The add button remains disabled until a live collector has authenticated, executed
the remote loop, parsed all four required `/proc` files, and returned the available
interfaces and devices. Failed, unreachable, or incompatible targets are not saved.
Already-saved unavailable hosts stay configured and are retried every ten seconds.

## Dashboard

- one global interval: 1, 2, 3, 5, 10, 15, 30, or 60 seconds;
- aggregate CPU and dynamic per-core detail;
- application/kernel memory and cache as separate stacked layers, with optional
  automatic ZFS ARC accounting;
- network RX/TX throughput;
- disk read/write throughput, plus IOPS and utilisation in detail;
- at most six host cards per page and ten hosts total;
- English and Russian localization, system/light/dark themes, and persisted host
  order and selector preferences.

There are no alerts, telemetry, update checks, tray integration, or remote writes.

## Run and verify

The supported target is Ubuntu 24.04 or newer.

```shell
cargo run
cargo test
cargo clippy --all-targets -- -D warnings
```

Translations live in `assets/i18n`; English is the fallback language.

## Install

Build the release binary, then install it together with the application launcher
and icon under `/usr/local`:

```shell
make
sudo make install
```

The application can then be started as `multihost-monitor` or selected as
**MultiHost Monitor** in the desktop application launcher. To install only for
the current user instead, no root access is required:

```shell
make install PREFIX="$HOME/.local"
```

Use `sudo make uninstall` for the default system installation, or
`make uninstall PREFIX="$HOME/.local"` for the user installation. Packaging and
staging are also supported through `PREFIX` and `DESTDIR`, for example
`make install PREFIX=/usr DESTDIR=/tmp/package-root`.
