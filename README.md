# DISCLAIMER
AI was used in the creation of this tool.

# lumenbind

`lumenbind` is a small Linux brightness daemon for the Alienware AW3225QF. It
keeps the I²C device open, acknowledges keypresses over a private Unix socket,
and coalesces bursts so obsolete intermediate brightness values are not sent to
the display. It does not invoke or link against `ddcutil`.

This is the v0.1 service/CLI milestone. A Nix flake provides the package and
development environment; Home Manager, systemd user-service, and Niri
configuration live in the consuming system configuration.

## Build and run

```console
cargo build --release
target/release/lumenbind daemon
```

Or build and run the reproducible Nix package:

```console
nix build
nix run -- daemon
```

Enter the development environment with `nix develop`.

The daemon runs in the foreground and logs connection changes and failures to
stderr. The user needs read/write access to the relevant `/dev/i2c-*` device;
on NixOS this normally means `hardware.i2c.enable = true` and membership in the
`i2c` group. DDC/CI must be enabled in the monitor OSD.

In another terminal:

```console
lumenbind change 5
lumenbind change -20
lumenbind set 60
lumenbind get
lumenbind refresh
lumenbind status
```

`change` and `set` return as soon as the daemon accepts the new target. `get`
prints the last successfully written/read value; it does not touch hardware.
Only `refresh` performs an explicit monitor read and adopts that value.
Brightness is clamped to 0–100. Changes submitted while disconnected are
retained and applied relative to the first successful reading on reconnection.

The socket is selected in this order: `--socket PATH`, `LUMENBIND_SOCKET`, then
`$XDG_RUNTIME_DIR/lumenbind/control.sock`. The created runtime directory and
socket use modes 0700 and 0600. Exit status 2 means invalid arguments; status 1
means an IPC, daemon, discovery, or hardware error.

## Discovery safety

The daemon accepts only a valid EDID identifying manufacturer `DEL`, product
`0xA246`, and model descriptor `AW3225QF`. It starts from connected DRM
connectors. A connector `ddc` link is preferred; when drivers such as NVIDIA do
not expose one, only I²C adapters belonging to the connector's GPU are probed.
Candidate buses receive an EDID read at address 0x50. Address 0x37 is opened only
after the bus EDID matches exactly. No serial number is pinned. Discovery fails
closed if zero or multiple matching monitors are found.

## Eventual Niri bindings

The packaging milestone can bind keys to these four commands:

```text
lumenbind change 5
lumenbind change -5
lumenbind change 20
lumenbind change -20
```

## Verification

```console
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo nextest run
cargo audit
cargo build --release
```

Hardware validation is deliberately manual because it changes a physical
display. With the daemon running, record `lumenbind get`, issue a one-point
`change`, use `refresh` to verify it, then `set` the recorded value to restore
the display. The performance targets are under 10 ms p95 acknowledgement, under
5 MiB idle RSS, and no lost cumulative delta in a 25 Hz key-repeat burst.
