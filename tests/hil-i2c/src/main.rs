//! ESP32-P4 rev103 I²C master hardware check.
//!
//! Needs no external parts: it drives I2C0 on GPIO7 (SDA) / GPIO8 (SCL), which have
//! onboard pull-ups on the Waveshare ESP32-P4-ETH. On other boards, fit 2.2–4.7 kΩ
//! pull-ups to 3V3 or change the pins below. Output goes to UART0 (115200 8N1).
//!
//! Checks:
//! 1. Every 7-bit address on the bus completes with `Ok` or a NACK, and nothing hits the
//!    software timeout. If CONF_UPGATE is never set, the controller never generates a START
//!    and every transaction ends in `Error::Timeout`.
//! 2. Addresses with no device NACK on the address byte, for reads and multi-byte writes,
//!    with repeats so the driver's peripheral-reset recovery runs between attempts.
//! 3. The onboard ES8311 codec at 0x18 (Waveshare ESP32-P4-ETH) ACKs, and its fixed chip-ID
//!    registers read back correctly through `write_read`. This exercises the TX FIFO write
//!    path end to end. With the default `es8311` feature a missing codec is a failure; build
//!    with `--no-default-features` on boards without it, which makes this check opportunistic.
//! 4. Register level: bytes written to the DATA register (0x1c) are counted in
//!    `SR.txfifo_cnt`, and writes to `base + 0x100` are not.

#![no_std]
#![no_main]

use esp_backtrace as _;
use esp_hal::{
    Config,
    i2c::master::{AcknowledgeCheckFailedReason, Config as I2cConfig, Error, I2c, SoftwareTimeout},
    time::{Duration, Rate},
};
use esp_println::println;

esp_bootloader_esp_idf::esp_app_desc!();

const I2C0_BASE: usize = 0x500C_4000;
const REG_CTR: usize = 0x04;
const REG_SR: usize = 0x08;
const REG_FIFO_CONF: usize = 0x18;
const REG_DATA: usize = 0x1C;
const TXFIFO_START_ADDR: usize = 0x100;
const CTR_CONF_UPGATE: u32 = 1 << 11;
const FIFO_CONF_RX_TX_RST: u32 = 0b11 << 12;
/// Repeats per empty address, so error recovery runs between attempts.
const REPEATS: u32 = 5;
/// Onboard ES8311 codec on the Waveshare ESP32-P4-ETH and its fixed chip-ID registers.
const ES8311_ADDR: u8 = 0x18;
const ES8311_CHIP_ID: [(u8, u8); 2] = [(0xFD, 0x83), (0xFE, 0x11)];

fn fail(stage: &str) -> ! {
    println!("HIL_FAIL: {}", stage);
    loop {
        core::hint::spin_loop();
    }
}

fn rd(off: usize) -> u32 {
    unsafe { core::ptr::read_volatile((I2C0_BASE + off) as *const u32) }
}

fn wr(off: usize, v: u32) {
    unsafe { core::ptr::write_volatile((I2C0_BASE + off) as *mut u32, v) }
}

fn txfifo_cnt() -> u32 {
    (rd(REG_SR) >> 18) & 0x3f
}

/// Reset both FIFOs. `CONF_UPGATE` is set explicitly so this register check does not
/// depend on the HAL feature under test.
fn reset_fifos() {
    let fc = rd(REG_FIFO_CONF);
    wr(REG_FIFO_CONF, fc | FIFO_CONF_RX_TX_RST);
    wr(REG_CTR, rd(REG_CTR) | CTR_CONF_UPGATE);
    wr(REG_FIFO_CONF, fc & !FIFO_CONF_RX_TX_RST);
    wr(REG_CTR, rd(REG_CTR) | CTR_CONF_UPGATE);
}

fn expect_address_nack(op: &str, addr: u8, r: Result<(), Error>) {
    match r {
        Err(Error::AcknowledgeCheckFailed(AcknowledgeCheckFailedReason::Address)) => {}
        other => {
            println!("HIL_DETAIL: {} 0x{:02x} -> {:?}", op, addr, other);
            fail("empty address did not NACK on the address byte");
        }
    }
}

#[esp_hal::main]
fn main() -> ! {
    let p = esp_hal::init(Config::default());
    println!("HIL_BOOT_I2C rev103");

    // A bounded software timeout turns the old failure mode (endless spin) into a
    // reportable Error::Timeout.
    let cfg = I2cConfig::default()
        .with_frequency(Rate::from_khz(100))
        .with_software_timeout(SoftwareTimeout::Transaction(Duration::from_millis(50)));
    let mut i2c = match I2c::new(p.I2C0, cfg) {
        Ok(i2c) => i2c.with_sda(p.GPIO7).with_scl(p.GPIO8),
        Err(_) => fail("I2c::new"),
    };

    // 1 + 2: scan, then hammer every empty address.
    let mut acked = 0u32;
    let mut nacked = 0u32;
    for addr in 0x08u8..=0x77 {
        let mut buf = [0u8; 1];
        match i2c.read(addr, &mut buf) {
            Ok(()) => {
                acked += 1;
                println!("HIL_DETAIL: device acked at 0x{:02x}", addr);
            }
            Err(Error::Timeout) => {
                println!("HIL_DETAIL: read 0x{:02x} -> Timeout", addr);
                fail("transaction timed out (controller never completed)");
            }
            Err(e) => {
                expect_address_nack("read", addr, Err(e));
                nacked += 1;
                for _ in 0..REPEATS {
                    expect_address_nack("read", addr, i2c.read(addr, &mut buf));
                    expect_address_nack("write", addr, i2c.write(addr, &[0xA5, 0x5A, 0x00]));
                }
            }
        }
    }
    if nacked == 0 {
        fail("no empty address found to test NACK handling");
    }
    println!(
        "HIL_PROGRESS: scan acked={} nacked={} repeats_per_empty_addr={}",
        acked, nacked, REPEATS
    );

    // Positive path (board-dependent): the Waveshare ESP32-P4-ETH has an ES8311 audio
    // codec at 0x18 on this bus, with fixed chip-ID registers 0xFD = 0x83 and 0xFE = 0x11.
    // A register-pointer write followed by a read sends the address and data bytes through
    // the TX FIFO, so this checks the driver's write_fifo path end to end.
    let mut codec_checked = false;
    let mut probe = [0u8; 1];
    if i2c.read(ES8311_ADDR, &mut probe).is_ok() {
        for (reg, want) in ES8311_CHIP_ID {
            let mut val = [0u8; 1];
            match i2c.write_read(ES8311_ADDR, &[reg], &mut val) {
                Ok(()) if val[0] == want => {}
                other => {
                    println!(
                        "HIL_DETAIL: ES8311 reg 0x{:02x} -> {:?} val=0x{:02x} want=0x{:02x}",
                        reg, other, val[0], want
                    );
                    fail("ES8311 chip-ID register read mismatch");
                }
            }
        }
        codec_checked = true;
    } else if cfg!(feature = "es8311") {
        fail(
            "ES8311 expected at 0x18 did not ACK (build with --no-default-features on boards without it)",
        );
    }
    println!("HIL_PROGRESS: es8311_chip_id_checked={}", codec_checked);

    // 4: which register feeds the TX FIFO.
    reset_fifos();
    wr(TXFIFO_START_ADDR, 0xA5);
    let via_ram_window = txfifo_cnt();
    reset_fifos();
    wr(REG_DATA, 0xA5);
    wr(REG_DATA, 0x5A);
    let via_data = txfifo_cnt();
    reset_fifos();
    println!(
        "HIL_PROGRESS: txfifo_cnt after writes: base+0x100 x1 -> {}, DATA x2 -> {}",
        via_ram_window, via_data
    );
    if via_data != 2 {
        fail("DATA register writes did not reach the TX FIFO");
    }
    if via_ram_window != 0 {
        fail("base+0x100 unexpectedly fed the TX FIFO");
    }

    println!("HIL_PASS_I2C");
    loop {
        core::hint::spin_loop();
    }
}
