//! Switch head: reads the switches at the top of the collective and sends
//! them to the base. It has no USB function of its own.
//!
//! Wiring is in docs/hardware.md. Flash with `cargo run --bin head`.

#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_rp::bind_interrupts;
use embassy_rp::gpio::{Input, Level, Output, Pull};
use embassy_rp::peripherals::UART0;
use embassy_rp::uart::{
    BufferedInterruptHandler, BufferedUart, BufferedUartRx, Config as UartConfig,
};
use embassy_time::{Duration, Instant, Ticker, Timer, with_timeout};
use embedded_io_async::{Read, Write};
use helicopter_collective::link::{
    BASE_TIMEOUT_MS, BAUD, Decoder, HEAD_PERIOD_MS, MAX_FRAME, Message,
};
use helicopter_collective::switches::{Debouncer, SAMPLE_HZ, SWITCH_COUNT};
use static_cell::StaticCell;
use {defmt_rtt as _, panic_probe as _};

bind_interrupts!(struct Irqs {
    UART0_IRQ => BufferedInterruptHandler<UART0>;
});

/// Identifies this head to the base. Give each head you build its own.
const HEAD_ID: u8 = 1;

/// Shows the base's status on the panel light and the board's own LED, which
/// is hidden once the head is closed, or nothing while there is no base.
#[embassy_executor::task]
async fn status_task(mut rx: BufferedUartRx, mut lights: [Output<'static>; 2]) -> ! {
    let mut decoder = Decoder::new();
    let mut status = None;
    let mut heard_at = Instant::now();
    let mut byte = [0];
    loop {
        // Times out often enough to keep the LED's shortest blink sharp.
        match with_timeout(Duration::from_millis(10), rx.read(&mut byte)).await {
            Ok(Ok(_)) => {
                if let Some(Message::Base(new)) = decoder.push(byte[0]) {
                    status = Some(new);
                    heard_at = Instant::now();
                }
            }
            // A line held low reports errors endlessly, so don't spin on it.
            Ok(Err(_)) => Timer::after_millis(1).await,
            Err(_) => {}
        }
        if heard_at.elapsed() > Duration::from_millis(BASE_TIMEOUT_MS) {
            status = None;
        }
        let lit = status.is_some_and(|s| s.is_lit(Instant::now().as_millis()));
        for light in &mut lights {
            light.set_level(lit.into());
        }
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());

    let mut uart_config = UartConfig::default();
    uart_config.baudrate = BAUD;
    static TX_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    static RX_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    let uart = BufferedUart::new(
        p.UART0,
        p.PIN_0,
        p.PIN_1,
        Irqs,
        TX_BUF.init([0; 64]),
        RX_BUF.init([0; 64]),
        uart_config,
    );
    let (mut tx, rx) = uart.split();
    let lights = [
        Output::new(p.PIN_22, Level::Low),
        Output::new(p.PIN_25, Level::Low),
    ];
    spawner.spawn(status_task(rx, lights).unwrap());

    // In the order given in src/switches.rs.
    let switches: [Input<'static>; SWITCH_COUNT] = [
        Input::new(p.PIN_2, Pull::Up),
        Input::new(p.PIN_3, Pull::Up),
        Input::new(p.PIN_4, Pull::Up),
        Input::new(p.PIN_5, Pull::Up),
        Input::new(p.PIN_6, Pull::Up),
        Input::new(p.PIN_7, Pull::Up),
        Input::new(p.PIN_8, Pull::Up),
        Input::new(p.PIN_9, Pull::Up),
        Input::new(p.PIN_10, Pull::Up),
        Input::new(p.PIN_11, Pull::Up),
        Input::new(p.PIN_12, Pull::Up),
        Input::new(p.PIN_13, Pull::Up),
        Input::new(p.PIN_14, Pull::Up),
        Input::new(p.PIN_15, Pull::Up),
        Input::new(p.PIN_16, Pull::Up),
        Input::new(p.PIN_17, Pull::Up),
        Input::new(p.PIN_18, Pull::Up),
        Input::new(p.PIN_19, Pull::Up),
        Input::new(p.PIN_20, Pull::Up),
        Input::new(p.PIN_21, Pull::Up),
    ];

    info!("head {} running", HEAD_ID);
    let mut debouncer = Debouncer::new();
    let mut ticker = Ticker::every(Duration::from_hz(SAMPLE_HZ));
    let mut sample: u64 = 0;
    loop {
        let closed = switches.iter().enumerate().fold(0u32, |bits, (i, switch)| {
            bits | ((switch.is_low() as u32) << i)
        });
        let buttons = debouncer.sample(closed);

        if sample.is_multiple_of(HEAD_PERIOD_MS * SAMPLE_HZ / 1000) {
            let mut frame = [0; MAX_FRAME];
            let message = Message::Head {
                id: HEAD_ID,
                buttons,
            };
            if tx.write_all(message.encode(&mut frame)).await.is_err() {
                warn!("link write failed");
            }
        }
        sample += 1;
        ticker.next().await;
    }
}
