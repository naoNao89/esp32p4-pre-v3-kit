# ESP32-P4 rev103 I²C master hardware check

A small, standalone, non-publishable fixture that checks the I²C master driver on pre-v3
(rev 1.3) silicon. It covers the backport of
[esp-rs/esp-hal#6108](https://github.com/esp-rs/esp-hal/pull/6108) ("Fix P4 I2C") in
`patches/esp32p4-pre-v3.patch`:

- `i2c_master.has_conf_update` (and `can_estimate_nack_reason`) for the ESP32-P4. Without
  `CTR.CONF_UPGATE`, the configuration written over APB never reaches the I²C core: the
  controller generates no START, and every transaction ends in `Error::Timeout`, or spins
  forever with the default `SoftwareTimeout::None`.
- `write_fifo()` on the P4 must write the `DATA` register (`0x1c`). The pinned snapshot wrote
  TX bytes to `base + 0x100`, which never enters the TX FIFO, so neither the address byte nor
  any payload was sent.

## Hardware

- An ESP32-P4 rev 1.3 board (`espflash board-info` reports `103`).
- I2C0 on **GPIO7 (SDA) / GPIO8 (SCL)** with pull-ups. The Waveshare ESP32-P4-ETH has 2.2 kΩ
  onboard pull-ups there and an **ES8311 audio codec at 0x18** on the same bus. No external
  parts are needed.
- Console on UART0 (115200 8N1). On the Waveshare board that is the USB-C CH343 bridge.

The default `es8311` feature requires the codec at 0x18 and checks its fixed chip-ID registers
(`0xFD` = `0x83`, `0xFE` = `0x11`) through `write_read`. That is the end-to-end check of the TX
FIFO path. On boards without it, build with `--no-default-features`: the remaining checks then
need nothing on the bus except pull-ups.

## Checks

1. Scan `0x08..=0x77`: every address completes with `Ok` or a NACK, and none hits the 50 ms
   software timeout.
2. Every empty address NACKs on the address byte (`AcknowledgeCheckFailed(Address)`) for a
   1-byte read and a 3-byte write, 5 times each, so the driver's peripheral-reset error
   recovery runs between attempts.
3. ES8311 chip ID (feature `es8311`).
4. Register level: two writes to `DATA` give `SR.txfifo_cnt == 2`, and a write to
   `base + 0x100` gives `0`.

The fixture prints `HIL_PASS_I2C` on success or `HIL_FAIL: <stage>` otherwise.

## Prepare, build, flash

From the repository root:

```sh
REPO_ROOT=$(pwd -P)
rustup target add riscv32imafc-unknown-none-elf
mkdir -p target
cargo run --bin cargo-esp32p4-pre-v3 -- prepare target/hil-i2c
(
  cd "$REPO_ROOT/tests/hil-i2c" || exit 1
  cargo build --locked --release
  espflash board-info -p /dev/ttyACM0   # must report revision v1.3
  espflash flash --chip esp32p4 --monitor -p /dev/ttyACM0 \
    "$REPO_ROOT/target/hil-i2c-build/riscv32imafc-unknown-none-elf/release/hil-i2c"
)
```

Build from the fixture directory so that its `.cargo/config.toml` applies (target, linker
script, `ESP_HAL_CONFIG_MIN_CHIP_REVISION=103`, `target-dir`). Adjust `-p` for your serial
port.

## Recorded result

One Waveshare ESP32-P4-ETH, chip revision v1.3, 40 MHz crystal, ROM
`esp32p4-eco2-20240710`, 2026-12-15, default 360 MHz `Config`, Rust 1.100.1:

| SDK prepared from | Output |
|---|---|
| patch before this change | `HIL_DETAIL: read 0x08 -> Timeout`, then `HIL_FAIL: transaction timed out (controller never completed)` |
| metadata hunks only (old `write_fifo`) | `scan acked=0 nacked=112`, then `HIL_FAIL: ES8311 expected at 0x18 did not ACK` |
| this patch | `device acked at 0x18`, `scan acked=1 nacked=111 repeats_per_empty_addr=5`, `es8311_chip_id_checked=true`, `txfifo_cnt after writes: base+0x100 x1 -> 0, DATA x2 -> 2`, `HIL_PASS_I2C` |
