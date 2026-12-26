# A Pebble Round 2 itself, on the bench

Pebble OS as it is built for the watch — `getafix@dvt2`, the Round 2's own
board — running on a model of the watch's own hardware: SiFli's SF32LB52J,
and the parts wired to it. [`demo/pebble`](../pebble/README.md) runs the
same system on the board Pebble OS has for emulators, whose devices were
designed to be emulated. Here the drivers are the ones on a wrist, and
what they drive is modelled register by register.

```sh
just demos round2        # or: python3 web/demo_build.py --demo round2
just serve               # then pick "Pebble Round 2"
```

It is worn as the other is: click it and use the arrow keys, touch its
screen, drop a `.pbw` on it. The door's commands are the same, but for what
a real watch is not told:

- `battery 20 charging`, `shake`, `light 5`, `motion 0 1000 0` and
  `temperature 31` change the world around the watch, and its own power
  chip, accelerometer and light sensor measure it.
- `phone on` and `hours 24` are the emulator's; here the first is the
  radio's business and the second is in the watch's Settings.

## What is emulated

`crates/armv6m/src/sf32/` is the chip and `parts.rs` in it the board:

| on the watch | modelled |
|---|---|
| boot ROM | as far as finding the bootloader in the flash's table |
| bootloader, firmware, resources | the real ones, from flash |
| Cortex-M33 at 240 MHz | the crate's own, with this chip's 12 MPU regions |
| clocks, sleep, wake-up, watchdog, RTC, timers, DMA, CRC, AES, random numbers | the registers Pebble OS's drivers use |
| GD25Q256E flash, PSRAM | commands, and the time programming and erasing take |
| LS013B7DD02 display on the LCD controller | the picture as the panel latches it |
| CST816S touch, buttons, backlight | on their pins and I2C bus |
| LIS2DW12 accelerometer, MMC5603 compass, W1160 light sensor | registers, FIFO and interrupts |
| nPM1300 power chip and battery | voltage, current, charging, temperature |
| AW86225 motor driver | when it plays |
| Bluetooth | a controller, at HCI: it advertises, and nothing connects |

Not here: a phone over Bluetooth. The controller answers the firmware's
commands and the watch advertises, but there is no radio for anyone to
hear it with. The bench's phone speaks Pebble Protocol on the firmware's
console instead, a transport the firmware has for its developers: the
watch counts it as its phone, shows it connected, and takes its time and
its apps from it. Nor is there sound: the microphone hears silence, and the speaker's
samples go nowhere.

The model is made from Pebble OS's drivers and the parts' data sheets, and
has not been compared with a watch. What the firmware never does with a
register, the model may have wrong.

## What is left out of the firmware

Two files in Pebble OS's tree are licensed by their makers for use only
with their own chips: the patch to the ROM of the chip's second processor,
which runs its Bluetooth controller, and the touch controller's firmware.
The build puts the headers in `stand-in/` in their places, so neither is
in the image, and neither was read to write the model: that processor and
that controller run no code here, and are modelled from the firmware's
side of them. Everything else in the image is Pebble OS as its own build
makes it, but that its logs are text (`CONFIG_LOG_HASHED=n`), where a
watch's are numbers for a tool to look up.

## What the build does

`build.sh` builds Pebble OS in its own container, lays its bootloader,
flash table, firmware and resources out as the watch's flash has them
(`image.py`), and turns the watch on once: a new one formats twenty
megabytes of file system, which takes a few seconds of the watch's time
and rather more of ours. The flash that leaves is what the demo starts
from. Then it is baked, and checked, as the other is, by
`demo/pebble/check.mjs`.

## Without a page

```sh
zaqaru-m0 flash.bin --part sf32lb52j --ms 6000 --press 2000:down:80 \
    --touch 3000:130:130:80 --frames shots/ --every 1
```

`--save-flash FILE` keeps the flash as the run left it, to start from
again; `--keys 1:4000:68656c700d` types `help` at the console.
