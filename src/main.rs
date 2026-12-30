//! Base controller: a USB joystick with collective and throttle axes, plus the
//! buttons sent up by the switch head (src/bin/head.rs).
//!
//! Pins, wiring and the calibration procedure are in docs/hardware.md.

#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_futures::join::join;
use embassy_rp::bind_interrupts;
use embassy_rp::flash::{Blocking, ERASE_SIZE, Flash};
use embassy_rp::gpio::{Input, Level, Output, Pull};
use embassy_rp::i2c::{self, I2c, InterruptHandler as I2cIrq};
use embassy_rp::peripherals::{FLASH, I2C0, I2C1, UART0, USB};
use embassy_rp::uart::{
    BufferedInterruptHandler, BufferedUart, BufferedUartRx, BufferedUartTx, Config as UartConfig,
};
use embassy_rp::usb::{Driver as UsbDriver, InterruptHandler as UsbIrq};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Ticker, Timer, with_deadline, with_timeout};
use embassy_usb::class::hid::{
    Config as HidConfig, HidBootProtocol, HidSubclass, HidWriter, State as HidState,
};
use embassy_usb::{Builder as UsbBuilder, Config as UsbConfig};
use embedded_hal_async::i2c::I2c as I2cBus;
use embedded_io_async::{Read, Write};
use helicopter_collective::axis::{AxisCal, field_angle_deg};
use helicopter_collective::calibration::{Calibration, RECORD_LEN, Sweep};
use helicopter_collective::filter::OneEuroFilter;
use helicopter_collective::hid::{REPORT_DESCRIPTOR, REPORT_LEN, Report};
use helicopter_collective::indicator::Status;
use helicopter_collective::link::{
    BASE_PERIOD_MS, BAUD, Decoder, HEAD_TIMEOUT_MS, MAX_FRAME, Message,
};
use helicopter_collective::switches::CALIBRATE_CHORD;
use static_cell::StaticCell;
use tmag5273::TMag5273;
use tmag5273::types::DeviceVersion;
use {defmt_rtt as _, panic_probe as _};

bind_interrupts!(struct Irqs {
    I2C0_IRQ => I2cIrq<I2C0>;
    I2C1_IRQ => I2cIrq<I2C1>;
    UART0_IRQ => BufferedInterruptHandler<UART0>;
    USBCTRL_IRQ => UsbIrq<USB>;
});

// ── Constants ─────────────────────────────────────────────────────────────────

/// Axis sample and USB report period. Must match SAMPLE_PERIOD_S.
const TICK_MS: u64 = 4;
const SAMPLE_PERIOD_S: f32 = TICK_MS as f32 / 1000.0;
const TICKS_PER_S: u32 = 1000 / TICK_MS as u32;

/// One Euro Filter parameters, on travel in degrees. Starting points chosen
/// by calculation, NOT yet tuned against a hardware trace as the values in
/// examples/mag_read.rs were: those are for mT at 500 ms and don't carry over.
/// At rest the cutoff is 4 Hz (about 40 ms lag); at 30°/s it is about 13 Hz.
const MINCUTOFF_HZ: f32 = 4.0;
const BETA: f32 = 0.3;
const DCUTOFF_HZ: f32 = 1.0;

/// A 4-byte read takes about 0.7 ms at 100 kHz, so this only trips on a
/// stuck bus.
const I2C_TIMEOUT: Duration = Duration::from_millis(3);
/// Failed samples in a row before the sensor is configured again (100 ms).
const FAILURES_BEFORE_RESET: u32 = 25;

/// How long the calibrate input must be held, to start and again to finish.
const CALIBRATE_HOLD_TICKS: u32 = 2 * TICKS_PER_S;

/// Extent of flash this firmware uses, and the calibration sector at its end.
/// memory.x keeps the program out of that sector.
const FLASH_SIZE: usize = 2048 * 1024;
const CAL_OFFSET: u32 = (FLASH_SIZE - ERASE_SIZE) as u32;

// ── Shared state (accessed from multiple tasks) ────────────────────────────────

/// Buttons held on the head, written by `head_task`. Zero while no head is
/// connected.
static BUTTONS: AtomicU32 = AtomicU32::new(0);

/// The current `Status` as a byte, for `status_task` to send to the head.
static STATUS: AtomicU8 = AtomicU8::new(Status::Uncalibrated as u8);

/// Latest report. A Signal, not a queue, so the host always gets the newest
/// position and never a backlog.
static REPORT: Signal<CriticalSectionRawMutex, Report> = Signal::new();

type MyUsb = UsbDriver<'static, USB>;

// ── Embassy tasks ──────────────────────────────────────────────────────────────

#[embassy_executor::task]
async fn usb_task(mut device: embassy_usb::UsbDevice<'static, MyUsb>) -> ! {
    device.run().await
}

#[embassy_executor::task]
async fn hid_task(mut writer: HidWriter<'static, MyUsb, REPORT_LEN>) -> ! {
    loop {
        writer.ready().await;
        let report = REPORT.wait().await;
        // Only fails while the host has the device disabled; `ready` then
        // waits for it to come back.
        writer.write(&report.to_bytes()).await.ok();
    }
}

/// Receives the head's buttons, and releases them all if it goes quiet.
#[embassy_executor::task]
async fn head_task(mut rx: BufferedUartRx) -> ! {
    let mut decoder = Decoder::new();
    let mut connected = None;
    let mut deadline = Instant::now();
    let mut byte = [0];
    loop {
        // Only a good frame moves the deadline, so noise from an open
        // connector can't keep stale buttons held.
        match with_deadline(deadline, rx.read(&mut byte)).await {
            Ok(Ok(_)) => {
                if let Some(Message::Head { id, buttons }) = decoder.push(byte[0]) {
                    BUTTONS.store(buttons, Ordering::Relaxed);
                    deadline = Instant::now() + Duration::from_millis(HEAD_TIMEOUT_MS);
                    if connected != Some(id) {
                        info!("head {} connected", id);
                        connected = Some(id);
                    }
                }
            }
            // A line held low reports errors endlessly, so don't spin on it.
            Ok(Err(_)) => Timer::after_millis(1).await,
            Err(_) => {
                BUTTONS.store(0, Ordering::Relaxed);
                if connected.take().is_some() {
                    warn!("head disconnected");
                }
                // Keep listening, in stretches of the same length.
                deadline = Instant::now() + Duration::from_millis(HEAD_TIMEOUT_MS);
            }
        }
    }
}

/// Tells the head what its LED should show.
#[embassy_executor::task]
async fn status_task(mut tx: BufferedUartTx) -> ! {
    let mut ticker = Ticker::every(Duration::from_millis(BASE_PERIOD_MS));
    loop {
        if let Some(status) = Status::from_byte(STATUS.load(Ordering::Relaxed)) {
            let mut frame = [0; MAX_FRAME];
            tx.write_all(Message::Base(status).encode(&mut frame))
                .await
                .ok();
        }
        ticker.next().await;
    }
}

// ── Axes ───────────────────────────────────────────────────────────────────────

struct Axis<I2C> {
    name: &'static str,
    sensor: TMag5273<I2C>,
    filter: OneEuroFilter,
    failures: u32,
    /// Last good value, held through a sensor fault so that a loose wire
    /// can't slam an axis to one end.
    value: u16,
}

impl<I2C: I2cBus> Axis<I2C> {
    async fn new(name: &'static str, i2c: I2C) -> Self {
        let mut axis = Self {
            name,
            // `new` only stores its arguments.
            sensor: TMag5273::new(i2c, DeviceVersion::TMAG5273B1).unwrap(),
            filter: Self::new_filter(),
            failures: 0,
            value: 0,
        };
        axis.configure().await;
        axis
    }

    fn new_filter() -> OneEuroFilter {
        OneEuroFilter::new(MINCUTOFF_HZ, BETA, DCUTOFF_HZ, SAMPLE_PERIOD_S)
    }

    async fn configure(&mut self) {
        let done = with_timeout(I2C_TIMEOUT * 5, self.sensor.configure_angle()).await;
        if !matches!(done, Ok(Ok(()))) {
            warn!("{}: sensor not responding", self.name);
        }
    }

    /// Reads the magnet's angle, or `None` if the sensor or magnet is
    /// missing. Configures the sensor again if that goes on.
    async fn read(&mut self) -> Option<f32> {
        let angle = match with_timeout(I2C_TIMEOUT, self.sensor.get_xy()).await {
            Ok(Ok((x, y))) => field_angle_deg(x, y),
            _ => None,
        };
        if angle.is_some() {
            self.failures = 0;
        } else {
            self.failures = self.failures.saturating_add(1);
            if self.failures.is_multiple_of(FAILURES_BEFORE_RESET) {
                self.configure().await;
            }
        }
        angle
    }

    fn update(&mut self, angle: Option<f32>, cal: Option<AxisCal>) {
        if let (Some(angle), Some(cal)) = (angle, cal) {
            // Filter travel, not the angle, which jumps where it wraps.
            let travel = self.filter.update(cal.travel_deg(angle));
            self.value = cal.axis_value(travel);
        }
    }

    fn is_faulty(&self) -> bool {
        self.failures >= FAILURES_BEFORE_RESET
    }
}

// ── Calibration storage ────────────────────────────────────────────────────────

struct Store {
    flash: Flash<'static, FLASH, Blocking, FLASH_SIZE>,
}

impl Store {
    fn load(&mut self) -> Option<Calibration> {
        let mut record = [0; RECORD_LEN];
        self.flash.blocking_read(CAL_OFFSET, &mut record).ok()?;
        Calibration::from_record(&record)
    }

    /// Stops everything else for the tens of milliseconds an erase takes.
    fn save(&mut self, cal: &Calibration) -> Result<(), embassy_rp::flash::Error> {
        self.flash
            .blocking_erase(CAL_OFFSET, CAL_OFFSET + ERASE_SIZE as u32)?;
        self.flash.blocking_write(CAL_OFFSET, &cal.to_record())
    }
}

// ── Entry point ────────────────────────────────────────────────────────────────

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());

    // ── USB joystick ───────────────────────────────────────────────────────────

    let mut usb_config = UsbConfig::new(0x6666, 0x0002);
    usb_config.manufacturer = Some("Helicopter Collective");
    usb_config.product = Some("Helicopter Collective");
    usb_config.serial_number = Some("HC0001");
    // A single HID interface, so it isn't declared as a composite device.
    usb_config.composite_with_iads = false;
    usb_config.device_class = 0;
    usb_config.device_sub_class = 0;
    usb_config.device_protocol = 0;

    static CONFIG_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static BOS_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static MSOS_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static CTRL_BUF: StaticCell<[u8; 128]> = StaticCell::new();
    static HID_STATE: StaticCell<HidState> = StaticCell::new();

    let mut usb_builder = UsbBuilder::new(
        UsbDriver::new(p.USB, Irqs),
        usb_config,
        CONFIG_DESC.init([0; 256]),
        BOS_DESC.init([0; 256]),
        MSOS_DESC.init([0; 256]),
        CTRL_BUF.init([0; 128]),
    );
    let writer = HidWriter::<_, REPORT_LEN>::new(
        &mut usb_builder,
        HID_STATE.init(HidState::new()),
        HidConfig {
            report_descriptor: REPORT_DESCRIPTOR,
            request_handler: None,
            poll_ms: TICK_MS as u8,
            max_packet_size: 64,
            hid_subclass: HidSubclass::No,
            hid_boot_protocol: HidBootProtocol::None,
        },
    );
    spawner.spawn(usb_task(usb_builder.build()).unwrap());
    spawner.spawn(hid_task(writer).unwrap());

    // ── Link to the head ───────────────────────────────────────────────────────

    let mut uart_config = UartConfig::default();
    uart_config.baudrate = BAUD;
    static TX_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    // About 57 ms of the head's traffic.
    static RX_BUF: StaticCell<[u8; 256]> = StaticCell::new();
    let uart = BufferedUart::new(
        p.UART0,
        p.PIN_0,
        p.PIN_1,
        Irqs,
        TX_BUF.init([0; 64]),
        RX_BUF.init([0; 256]),
        uart_config,
    );
    let (tx, rx) = uart.split();
    spawner.spawn(head_task(rx).unwrap());
    spawner.spawn(status_task(tx).unwrap());

    // ── Axes ───────────────────────────────────────────────────────────────────

    // Separate buses let both sensors keep the same factory address, and
    // keep a fault in the lever's cable away from the collective.
    let mut collective = Axis::new(
        "collective",
        I2c::new_async(p.I2C0, p.PIN_21, p.PIN_20, Irqs, i2c::Config::default()),
    )
    .await;
    let mut throttle = Axis::new(
        "throttle",
        I2c::new_async(p.I2C1, p.PIN_27, p.PIN_26, Irqs, i2c::Config::default()),
    )
    .await;

    let mut store = Store {
        flash: Flash::new_blocking(p.FLASH),
    };
    let mut cal = store.load();
    info!("calibration loaded: {}", cal.is_some());

    let cal_button = Input::new(p.PIN_22, Pull::Up);
    let mut led = Output::new(p.PIN_25, Level::Low);
    let mut sweeps: Option<(Sweep, Sweep)> = None;
    let mut held_ticks = 0;
    let mut tick: u32 = 0;
    let mut ticker = Ticker::every(Duration::from_millis(TICK_MS));

    loop {
        let (collective_deg, throttle_deg) = join(collective.read(), throttle.read()).await;
        let buttons = BUTTONS.load(Ordering::Relaxed);

        if let Some((c, t)) = &mut sweeps {
            if let Some(deg) = collective_deg {
                c.update(deg);
            }
            if let Some(deg) = throttle_deg {
                t.update(deg);
            }
        }

        if cal_button.is_low() || buttons & CALIBRATE_CHORD == CALIBRATE_CHORD {
            held_ticks += 1;
        } else {
            held_ticks = 0;
        }
        // Equality, so that one long hold can't both start and finish.
        if held_ticks == CALIBRATE_HOLD_TICKS {
            if let Some((c, t)) = sweeps.take() {
                // An axis that wasn't swept keeps its old calibration.
                let new_collective = c.finish().or(cal.map(|cal| cal.collective));
                let new_throttle = t.finish().or(cal.map(|cal| cal.throttle));
                if let (Some(c), Some(t)) = (new_collective, new_throttle) {
                    let new = Calibration {
                        collective: c,
                        throttle: t,
                    };
                    match store.save(&new) {
                        Ok(()) => info!("calibration saved"),
                        Err(e) => {
                            warn!("calibration not saved: {}", defmt::Debug2Format(&e))
                        }
                    }
                    cal = Some(new);
                    // The filters' history is in the old calibration's terms.
                    collective.filter = Axis::<I2c<'static, I2C0, i2c::Async>>::new_filter();
                    throttle.filter = Axis::<I2c<'static, I2C1, i2c::Async>>::new_filter();
                    ticker.reset();
                } else {
                    warn!("calibration ignored: move both axes through full travel");
                }
            } else if let (Some(c), Some(t)) = (collective_deg, throttle_deg) {
                info!("calibrating");
                sweeps = Some((Sweep::new(c), Sweep::new(t)));
            } else {
                warn!("can't calibrate: a sensor or magnet is missing");
            }
        }

        collective.update(collective_deg, cal.map(|cal| cal.collective));
        throttle.update(throttle_deg, cal.map(|cal| cal.throttle));
        REPORT.signal(Report {
            collective: collective.value,
            throttle: throttle.value,
            buttons,
        });

        let faulty = collective.is_faulty() || throttle.is_faulty();
        let status = if sweeps.is_some() {
            Status::Calibrating
        } else if faulty {
            Status::SensorFault
        } else if cal.is_none() {
            Status::Uncalibrated
        } else {
            Status::Ready
        };
        STATUS.store(status as u8, Ordering::Relaxed);
        led.set_level(status.is_lit(Instant::now().as_millis()).into());
        if tick.is_multiple_of(TICKS_PER_S) {
            defmt::debug!(
                "collective {} deg -> {}, throttle {} deg -> {}, buttons {:#010x}",
                collective_deg,
                collective.value,
                throttle_deg,
                throttle.value,
                buttons
            );
        }
        tick = tick.wrapping_add(1);
        ticker.next().await;
    }
}
