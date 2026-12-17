# rockchiprs (Windows Rockusb fork)

Rust crates and tools to interact with Rockchip devices over USB.

This repository is a fork of [collabora/rockchiprs](https://github.com/collabora/rockchiprs)
that adds a native Windows transport for Rockchip's official **Rockusb** driver
(`rockusb.sys`). It allows flashing and device commands to run on Windows with
the official driver installed by Rockchip's DriverAssitant — no WinUSB/Zadig
driver replacement required.

## Highlights

- **Official Windows Rockusb driver support** — the `windows-driver` feature
  talks to `rockusb.sys` directly via its control ioctls and `\PIPE00`/`\PIPE01`
  bulk pipes.
- **No Zadig / WinUSB needed** — works alongside the official Rockchip tools.
- **TEST_EXTEND (0x85) / DDR memtest** — `ddrt` command supported, including
  long-running responses (the driver cancels pending I/O after 5 seconds; the
  transport re-arms the read until completion).
- **Shared protocol core** — the sans-io protocol implementation is unchanged
  from upstream `rockusb`.

## Repository layout

* [rockusb](rockusb/README.md) - Client-side implementation of the Rockchip USB protocol
  * `src/windows.rs` - Windows transport for the official Rockusb driver (`windows-driver` feature)
  * `src/diag.rs` - TEST_EXTEND (0x85) request/response messages
  * `examples/rockusb-windows.rs` - CLI example using the Rockusb driver transport
* [rockfile](rockfile/README.md) - Helpers for Rockchip-specific file formats
* [rockusb-mock](rockusb-mock/README.md) - Mock rockusb device for protocol testing

## Building on Windows

Requirements: Rust toolchain plus either the MSVC build tools or MinGW-w64
(`x86_64-pc-windows-gnu`).

```powershell
# GNU toolchain (MinGW-w64)
cargo build --release --target x86_64-pc-windows-gnu --features windows-driver --example rockusb-windows

# MSVC toolchain
cargo build --release --features windows-driver --example rockusb-windows
```

The binary is produced at `target\<triple>\release\examples\rockusb-windows.exe`.
Prebuilt binaries are attached to GitHub Releases (tags `v*`).

## Usage

```powershell
rockusb-windows.exe list                  # list devices (VID 0x2207)
rockusb-windows.exe db MiniLoaderAll.bin  # MaskROM control download (0x471/0x472)
rockusb-windows.exe ddrt 0x7 1            # TEST_EXTEND DDR memtest (alias: ddr-test)
rockusb-windows.exe --help
```

- `ddrt [mask] [loop]`: mask bits `0x1` data lines, `0x2` address lines,
  `0x4` own address (default `0x7`), `loop` repetitions (default `1`). The
  device runs the test synchronously; duration depends on RAM size (e.g. about
  270 seconds for 2 GB) and can be tens of minutes on large RAM.
  **Requirements**: TEST_EXTEND (0x85) is supported by stock Rockchip firmware
  only in **MaskROM mode**. Stock Rockchip `usbplug` does **not** implement it;
  to use `ddrt` in loader mode, the usbplug must be built with the TEST_EXTEND
  command handler added (e.g. `f_memtest.c`).
- `chip-info`, `flash-id` and `flash-info` require the device to be in
  **loader mode** (usbplug/u-boot running), not MaskROM.
- Set `ROCKUSB_DEBUG=1` in the same terminal session to dump bulk-in/bulk-out
  transfers.
- Other transports: `cargo run --example rockusb --features nusb` and
  `cargo run --example rockusb-libusb --features libusb`.

## Windows notes

- The device must be in MaskROM/loader mode (VID `0x2207`) and bound to the
  official Rockusb driver.
- `rockusb.sys` and WinUSB/Zadig are mutually exclusive for a given device; if
  the device is bound to WinUSB, use the `rockusb-libusb` example instead.
- `rockusb.sys` cancels any pending bulk read/write after a hardcoded 5 seconds
  (`STATUS_CANCELLED`, user-mode `ERROR_OPERATION_ABORTED` / 995). The Windows
  transport retries on 995 until the overall deadline (30 minutes for DIAG
  commands).
- If a session is aborted with an I/O error, power-cycle the device to re-enter
  MaskROM/loader mode.
- `chip-info`, `flash-id` and `flash-info` only work in **loader mode** (not
  MaskROM). Under `rockusb.sys` they may time out; this is a known limitation
  of the official driver and also happens with the original Rockchip Windows
  tool.

## Relationship to upstream and credits

- Based on [collabora/rockchiprs](https://github.com/collabora/rockchiprs)
  (MIT OR Apache-2.0).
- The Windows `rockusb.sys` driver ABI (control ioctls, `\PIPE00`/`\PIPE01`
  bulk pipes, device enumeration) was implemented with reference to
  [FantasyGmm/rkdevtool-next](https://github.com/FantasyGmm/rkdevtool-next)
  (MIT), which in turn credits `chang196700/rkdeveloptool-rs`.
- Fork-specific changes: `windows-driver` transport (`rockusb/src/windows.rs`),
  TEST_EXTEND (0x85) support (`rockusb/src/diag.rs`, `operation.rs`,
  `device.rs`), Windows CLI example (`examples/rockusb-windows.rs`), and the
  5-second driver-cancel retry handling.

## License

Licensed under either of MIT or Apache-2.0 at your option. See
[LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE). Upstream
copyright notices are preserved.
