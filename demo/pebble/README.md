# A Pebble Round 2, on the bench

Pebble OS — [coredevices/PebbleOS](https://github.com/coredevices/PebbleOS),
the watch's own firmware — running on a board zaqaru's kernel emulates,
drawn on the page as the watch it is: a round screen 260 pixels across in
Pebble's 64 colours, four buttons, and a touchscreen.

```sh
just demos pebble        # or: python3 web/demo_build.py --demo pebble
just serve               # then pick "Pebble (emulator board)"
```

Click the watch and use the arrow keys — left is back, right is select —
or the buttons drawn beside it, or touch its screen with the pointer: a
tap opens the row under it, a drag up or down scrolls, and a swipe to the
right goes back. The watchface itself takes no touch — Pebble OS gives
watchfaces none — so press select for the launcher first. Its picture
dims when its backlight goes out, three seconds after it was last used,
and it shakes when its motor runs.

The terminal under it is a session with the bench: `press select`, `tap
130 130`, `battery 20 charging`, `shake`, `phone on`, `hours 24`,
`notify`, `alarm`, `help`. And `pbl` types a line at the firmware's own
console and shows what it says: `pbl help`, `pbl pebble version`, `pbl
pebble time show`.

## Its phone

A watch gets its time zone and its apps from a phone, over Pebble
Protocol. This one's phone is the bench: zaqaru's kernel speaks Pebble
Protocol to the firmware, in frames on its console, as Pebble OS's own
tools do to this board (`crates/armv6m/src/phone.rs`).

- **Time zone.** The page tells the door where it is shown — `zone -300
  America/New_York` — and the phone sets the watch's clock and zone. By
  its name the firmware knows the zone's daylight saving, from its own
  table; `pbl pebble time show` says what it made of it.
- **Apps.** Choose a `.pbw` with **Install app…**, below the watch, or drop
  one on the watch or the terminal: it is uploaded
  to the container, and the phone installs it — its entry in the watch's
  app database, then its binary, resources and worker as the watch asks
  for them — and the watch starts it. `apps` lists what there is, and
  `install bench` installs the bench's own (`app/`, built with the app SDK
  of the same Pebble OS checkout). A Round 2 takes an app built for
  `gabbro`, or for `chalk`, the first Pebble Round, which its firmware
  scales; the door says which platforms a `.pbw` was built for if neither.

- **Its phone.** It plays music, which the watch's Music app shows and
  works; gets calls, which the watch answers or declines; and sends the
  weather and the calendar's events, with their reminders. There is a button
  for some of it below the watch, and more to type: `music Ada - Tea`, `call
  Ada, 555 0199`, `weather Paris: 18 rain 21 12`, `event 15 30 Standup @ the
  kitchen`. `open` and `remove` are for apps it has installed.
- **Voice.** A notification can be replied to, by voice or with a canned
  message: Select, then Reply. `say on my way` is what the watch hears when
  it next listens. A Round 2 has a microphone and no speaker, and the sound
  it is given is a voice's only in pitch and rhythm: the phone is told the
  words.
- **JavaScript.** An app's other half (PebbleKit JS) runs in the page while
  the watch runs the app: `Pebble.sendAppMessage` and `appmessage`, both ways;
  `localStorage`, kept from one time to the next; location, if the browser is
  let have it; and its settings page, opened by **App settings…** below the
  watch, where what it logs is too. It runs in a sandboxed frame, kept from
  the page. Its web requests are the browser's, so a server has to allow other
  sites' (CORS). Timelines, app glances and Pebble accounts are not there. A
  settings page on the web has to give its answer to the `return_to` in its
  address, as for the SDK's emulator; one made by Clay needs nothing.

## What is emulated

Not the watch's hardware. Pebble OS has a board of its own for emulators,
`qemu_pebble`, whose `m33` core is what a Round 2's firmware (`getafix`,
the platform apps call `gabbro`) is built for when it is to run without a
watch: a Cortex-M33, 512 KiB of RAM and 16 MiB more of PSRAM, and a small
set of devices designed to be emulated — UARTs, a clock, a display that
shows a framebuffer, buttons, a touchscreen, an external flash, a
watchdog — each with a driver of its own in Pebble OS. That board is what
`crates/armv6m/src/pebble.rs` is, modelled from those drivers and the
board's devicetree; and the Cortex-M33 is the crate's third core, ARMv8-M
Mainline: stack limits, the MPU of bases and limits, the acquiring loads
and releasing stores.

So this is the same firmware and the same apps a watch runs, on the same
instruction set, and none of a Round 2's chips: no SF32LB52, no Bluetooth
radio, no accelerometer. What a watch senses, this firmware is *told*, in
frames on one of its UARTs — the battery, a tap, whether a phone is
connected — which is what the door's `battery`, `shake` and `phone` send
(see `armv6m::pebble::protocol`). The real board, with its SiFli chip, is
[`demo/round2`](../round2/README.md).

What this firmware cannot be told, the door has no command for. A Round 2
has no heart rate monitor, and its firmware says so if sent a heart rate.
Steps it takes (`qemu 12 0000001234`) and shows nowhere: the Health app
is turned on from a phone's app, which the bench's phone does not go as
far as being. A notification and an alarm come from the firmware's
console, which has commands to raise them.

## Against Pebble OS's own emulator

Pebble OS runs this board in a QEMU of its own, `qemu-pebble`. The
machine here is checked against it, as a black box: run, and asked — its
source is not read, and none of it is here.

- **Registers.** `reference/run.sh` starts that emulator held at reset and
  asks it, through its debugger stub, what each register of each device
  and of the core reads: out of reset, written with all ones and with
  zero, and through the sequences in `reference/registers.txt` — over a
  thousand reads. `cargo test -p zaqaru-armv6m --test pebble_reference`
  asks the machine here the same and wants the same answers. Three
  addresses are allowed to differ, each with its reason
  (`crates/armv6m/tests/pebble-reference-differs.txt`): the reference's
  clock is its host's, for one.
- **Screens and the console.** Booted side by side, the two draw the same
  launcher and the same Settings, pixel for pixel, once the picture here
  is dimmed by the backlight's level as that emulator's screenshots are;
  the firmware logs the same lines on both; and it leaves the same values
  in every register it programs. That was compared by hand, and is not a
  test.

What that leaves unknown is what no read shows: how fast the board's two
timers count, when its clock's alarm fires, how fast its speaker drains.
The firmware uses none of them.

## What the build does

`build.sh` builds Pebble OS at the commit `web/demo_build.py` names, in
the container Pebble OS's own CI builds it in (`pbl configure --board
qemu_pebble/m33 -DCONFIG_PLATFORM_GABBRO=y pebble/apps/normal`), and takes
three files from it: the internal flash's image, the external flash's —
the system's resources and its file system, trimmed of its erased tail —
and the firmware's ELF, for symbols and DWARF. It builds the bench's app
(`app/`) with the same checkout's app SDK. Those go in a container
with the bench's front door (`zaqaru-m0 door --watch`), and the container
is baked into a module. `check.mjs` then wears it: boots it, touches its
screen, presses its buttons, shakes it, sends it a notification and an
alarm, puts it on the charger, has its phone set its time zone and
install the app, and looks at the screen after each.

The first build of Pebble OS takes a while, and the container it builds
in is large; the checkout and its build directory are kept in
`target-demo/pebbleos` between builds. `PEBBLE_FIRMWARE` and
`PEBBLE_FLASH` name images already built instead — a Pebble OS CI
artifact's, or an SDK's `qemu_micro_flash.bin` and `qemu_spi_flash.bin` —
and `PEBBLE_APPS` a directory of `.pbw` files to offer, there being no
checkout to build the bench's own from.

## The board file

```
chip     pebble
image    /pebble/firmware.bin     # flat, or an ELF
archive  /pebble/pebbleos.elf     # the same firmware, for its symbols
extflash /pebble/flash.bin
```

The watch is told the time at power-on, from the container's wall clock:
UTC, since the container has no time zone to offer, and the watch none of
its own, a phone being what gives it one. So the page, once the watch is
up, has the bench's phone give it the zone where the page is shown (`zone
MINUTES NAME`: see "Its phone"). Without a page the watch keeps UTC.

## Without a page

```sh
zaqaru-m0 firmware.bin --part pebble --extflash flash.bin --ms 10000 \
    --press 6000:select:120 --qemu 8000:5:1401 --frames shots/
```

runs the watch for ten of its seconds, presses select at six, puts it on
the charger at eight, and writes every 35th frame it draws (`--every 1`
for all of them) as a PPM named for the moment it was drawn. `--touch 7000:130:130:80` is a finger, and
`--keys 3:9000:68656c700d` types `help` at the firmware's console,
`--zone 6000:-300:America/New_York` has a phone set its time zone, and
`--install 7000:app.pbw` install an app.
