# Hardware

## Target

| Component | Detail |
|---|---|
| MCU | Raspberry Pi RP2350 (ARM Cortex-M33, dual-core) |
| Chip variant | `rp235xa` (used in embassy-rp feature flags) |
| Build target | `thumbv8m.main-none-eabihf` |
| Boards | Two Pimoroni Pico Plus 2 (Pico pinout, USB-C): one in the base, one in the switch head |
| Sensors | Two TMAG5273B1 Hall-effect magnetometers, one per axis, both read by the base |
| Status light | Onboard LED on PIN_25 of each board, and a 3 mm LED on the head's panel |
| USB | HID joystick from the base (`src/main.rs`); CDC-NCM Ethernet in `examples/usb_web_server.rs` |
| Debugging | SWD via a Raspberry Pi Debug Probe, using probe-rs with RTT logging |

This is `no_std` / `no_main` firmware — there is no operating system, no heap allocator, and no standard library on the ARM target. Pure logic that doesn't touch peripherals lives in `src/` and is target-gated so it can also compile and run under `std` on the host — see [Testing](development.md#testing).

The Pico Plus 2 carries the RP2350B, but only pins that the A variant also has are used, so the `rp235xa` feature still applies. A Pico 2 works too, except that its connector is micro-USB.

## Base Pins

| Pin | Connects to |
|---|---|
| GP0 / GP1 | Head link TX / RX (UART0) |
| GP20 / GP21 | Collective sensor SDA / SCL (I2C0) |
| GP26 / GP27 | Throttle sensor SDA / SCL (I2C1) |
| GP22 | Optional calibrate button to ground |
| 3V3(OUT), GND | Both sensors |
| VBUS, GND | Head power, VBUS through a 200 mA resettable fuse |

Each sensor has its own I2C bus, so both keep the B1 variant's fixed address (0x22) and a fault in the lever's cable can't take the collective down with it. Fit 2.2–4.7 kΩ pull-ups on SDA and SCL if the breakout boards don't have them; the RP2350's internal ones are too weak for the cable up the lever.

### Axis sensing

Each sensor stays still while a diametrically magnetised magnet turns in front of it, square to the magnet's axis and centred on it. The collective's magnet is on the pivot itself. The lever's tube runs through the twist grip, so the throttle's magnet is on a small pinion beside the tube, geared up from the grip. The gearing needs no setting in firmware as long as the magnet turns between 10° and 170° over full travel.

The firmware takes the angle from the ratio of X to Y, so the field's strength, and the exact gap, mostly cancel out. Aim for 10–60 mT at the chip: below about 5 mT the firmware treats the magnet as missing, and above 80 mT the sensor clips. Keep steel screws and bearings away from the magnets, since they bend the field.

## Head Link

A plain 3.3 V UART at 250 kbaud, full duplex, over four wires in the lever's tube. There are no transceivers: it is one short cable with one device at each end. `src/link.rs` defines the frames. The head sends its buttons 500 times a second with a CRC, and the base releases every button after 50 ms without a good frame. For a longer cable, RS-485 or similar transceivers can go on the same two data lines.

| Joint pin | Signal | Base | Head |
|---|---|---|---|
| 1 | 5 V | VBUS through the fuse | VSYS through a Schottky diode, anode to the joint |
| 2 | GND | GND | GND |
| 3 | Base to head | GP0 through 330 Ω | GP1 |
| 4 | Head to base | GP1 | GP0 through 330 Ω |

- Fit 10 kΩ from GP1 to 3V3 at both ends, so an open joint reads as an idle line.
- The diode stops a PC plugged into the head from feeding power back down the lever. The resistors limit the current into whichever board is unpowered.
- Bond the aluminium tube to GND at the base only.
- The joint is safe to part while powered as far as the firmware is concerned. Use a connector whose pins can't touch the wrong contacts on the way in, with the socket half on the lever, since that is the powered side.

### Head switches

Every switch closes to GND; the head uses its internal pull-ups, so no resistors are needed. Left, right, up and down are as seen from the seat.

| Switch | Pins | Buttons on the PC |
|---|---|---|
| Left thumb hat: up, down, left, right, press | GP2–GP6 | 1–5 |
| Right thumb hat: up, down, left, right, press | GP7–GP11 | 6–10 |
| Push buttons, left to right | GP12–GP14 | 11–13 |
| Two-position toggles, left to right | GP15–GP17 | 14–16 |
| Left rocker up, down | GP18, GP19 | 17, 18 |
| Right rocker up, down | GP20, GP21 | 19, 20 |

The panel's status light goes from GP22 through 330 Ω to the LED's long leg, with the short leg to GND.

The PC always sees 32 buttons, so changing heads doesn't change the device. Give each head you build its own `HEAD_ID` in `src/bin/head.rs`; the base logs which one is fitted. Collective is the Z axis and throttle is the slider.

## Calibration

Needed once after building, and again if a magnet or sensor moves. Until then both axes report 0.

1. Lower the collective fully and turn the throttle to idle.
2. Press both thumb hats in for 2 seconds (or hold the button on GP22) until the LED blinks fast, then let go.
3. Move each axis slowly to its far stop and back.
4. Press both hats in for 2 seconds again. The LED goes steady, and the result is kept in the base's flash. Swapping heads doesn't affect it.

The direction comes from step 1, so it doesn't matter which way round a sensor or magnet is fitted. An axis that wasn't moved keeps its previous calibration.

The base's LED and the head's panel light show the same thing:

| LED | Meaning |
|---|---|
| Steady | Working |
| Slow blink, once a second | Not calibrated |
| Fast blink | Calibrating |
| Brief flash every 2 seconds | A sensor or its magnet isn't being read; that axis holds its last position |
| Off, on the head only | No link to the base |

## Sensor Data

The rest of this section describes `examples/mag_read.rs`. The joystick firmware uses only X and Y, through `src/axis.rs`.


The TMAG5273 reports raw ADC counts for X/Y/Z magnetic field and temperature. `src/units.rs` converts these into engineering units (mT, °C); `src/filter.rs` smooths the magnetic axes with a One Euro Filter before use. See `examples/mag_read.rs` for the full read → convert → filter → log pipeline.

## Memory Layout

Defined in `memory.x`:

| Region | Start | Size | Notes |
|---|---|---|---|
| FLASH | `0x10000000` | 2044K | |
| (calibration) | `0x101FF000` | 4K | Kept out of `memory.x` so the program can't overwrite it |
| RAM | `0x20000000` | 512K | Striped across 8 banks for performance |
| SRAM4 | `0x20080000` | 4K | |
| SRAM5 | `0x20081000` | 4K | |

`build.rs` copies `memory.x` into `OUT_DIR` so the linker can find it.

## USB Debug Probe Access

Flashing and debugging go through a [Raspberry Pi Debug Probe](https://www.raspberrypi.com/products/debug-probe/) connected over USB. See the [README](../README.md#development-setup) for host udev setup — permissions have to be granted on the host, not inside the devcontainer.
