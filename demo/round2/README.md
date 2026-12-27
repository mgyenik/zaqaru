# A Pebble Round 2 itself, on the bench

The software a Pebble Round 2 ships with — the bootloader, Pebble OS
v4.48.4, its resources and the recovery firmware, byte for byte as their
makers publish them — running on a model of the watch's own hardware:
SiFli's SF32LB52J, and the parts wired to it. [`demo/pebble`](../pebble/README.md)
runs Pebble OS on the board it has for emulators, whose devices were
designed to be emulated, from a build with a console. Here the firmware is
the one on a wrist, and what it drives is modelled register by register.

```sh
just demos round2        # or: python3 web/demo_build.py --demo round2
just serve               # then pick "Pebble Round 2"
```

It is worn as the other is: click it and use the arrow keys, touch its
screen. **Install app…**, below it, puts a `.pbw` of yours on it, as does
dropping one on it; what came of that is said there. An app built for
`gabbro` or `chalk` runs, if its SDK is no newer than the firmware: the
watch refuses one that is, on its screen. What the app logs is in the
board's panel, with the rest of its console. The door's commands are the same, but for what
a real watch is not told:

- `battery 20 charging`, `shake`, `light 5`, `motion 0 1000 0` and
  `temperature 31` change the world around the watch, and its own power
  chip, accelerometer and light sensor measure it.
- `phone off`, `phone away`, `notify Ada: The kettle is on`, `hours 24`,
  `zone` and `install` are done by a phone the watch is paired with, over
  Bluetooth.
- `alarm` and `pbl` are not here: they type at the firmware's console, and
  what ships has none. The watch's own Alarms app sets an alarm.

## Developing an app

```sh
just dev round2 ~/my-watchface      # its project, or a .pbw something else builds
```

Each time the app's source is saved it is built, with the Pebble SDK's own
`pebble build`, and put on the watch in the open page, which is not reloaded.
What a build that fails says is shown below the watch, and the last one that
worked stays on it. `just dev pebble PATH` is the same on the emulator board.
`web/live_app.py` does the watching.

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
| Bluetooth | a controller, at HCI, its link, and a phone at the other end |

The phone finds the watch as it advertises, connects, pairs with it by
comparing six digits, encrypts what they say, and speaks Pebble Protocol
over the GATT service the watch looks for on one. It sets the time, sends
notifications, sets the clock's style, installs apps and runs their
JavaScript, plays music, gets calls, takes dictation, and sends the weather and the calendar
(see [the other's README](../pebble/README.md)), and does no more
of what the Pebble app does. The packets are modelled, not the radio waves:
none is lost but by the phone being away.

The microphone hears silence, or what `say` says near it: a voice's pitch
and rhythm, not its words, which the phone is told instead of recognizing
them. Or it hears you: hold **Hold to talk**, below the watch, while it listens,
and your microphone's sound is the watch's. The page grants it to the
container as a store, `services/microphone`, which the kernel reads while
the watch's microphone is on; **Play what it heard** is what reached the
phone. **Understand speech** fetches a small speech model, 47 MB, once, and
runs it in the page, on what the phone heard: the watch is told those words,
and your voice stays on your computer. The watch has no speaker.

The model is made from Pebble OS's drivers and the parts' data sheets, and
has not been compared with a watch. What the firmware never does with a
register, the model may have wrong.

## The software, and its licenses

`release.txt` names each file and its sha256; the build fetches them from
their makers' releases on GitHub, refuses one that differs, and changes
nothing in them. The flash table is made here, as Pebble OS's own build
makes it, since a release has none.

Pebble OS and its bootloader are open source. Within the firmware are two
pieces that are not, which their makers license for use only with their
own chips: a patch to the ROM of the chip's second processor, which runs
its Bluetooth controller, and the touch controller's firmware. Here they
are bytes the firmware copies: neither is run, and neither was read to
write the model, which has that processor and that controller from the
firmware's side of them. So neither they nor what this builds is in this
repository, and **what this builds is not to be published**: whoever wants
it builds it.

## What the build does

`build.sh` lays those files out as the watch's flash has them (`image.py`)
and turns the watch on once: a new one formats twenty megabytes of file
system, and has yet to meet its phone, so the phone seeks it, and the
watch's top button is pressed to accept. The flash that leaves, and the
phone's half of the bond, are what the demo starts from. Then it is baked,
and checked by `check.mjs`: with its buttons, its screen and its phone, as
there is no console to ask.

`bench.pbw`, the app that installs, is [`demo/pebble/app`](../pebble/app)
built with v4.48.4's SDK: an app built with a later one is refused.

## Without a page

```sh
zaqaru-m0 flash.bin --part sf32lb52j --ms 6000 --press 2000:down:80 \
    --touch 3000:130:130:80 --frames shots/ --every 1
```

`--save-flash FILE` keeps the flash as the run left it, to start from
again. `--phone MS:COMMAND` asks something of the phone — `pair`, `away`,
`notify FROM: TEXT` — and `--save-bond FILE` and `--bond FILE` keep what it
knows of the watch.
