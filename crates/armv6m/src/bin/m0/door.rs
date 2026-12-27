//! `zaqaru-m0 door`: a terminal session with Humility on the bench.
//!
//! ```sh
//! zaqaru-m0 door --archive build-….zip --probe usb --listen 0.0.0.0:80
//! ```
//!
//! `--probe` is the board's USB probe (`usb`), which Humility finds as
//! probe-rs finds any probe plugged in — named by its USB IDs, so that a
//! probe the page has connected beside it does not make the choice
//! ambiguous — or a GDB server's address, which a Humility built with the
//! GDB probe reaches as `gdb:ADDRESS`.
//!
//! Each connection is a session: a banner, a `$ ` prompt, and a line at a
//! time. `humility …` runs Humility against the probe, its output streamed
//! into the connection as it prints; `board` shows the board's own state —
//! under `serve` from the board thread, and on its own, beside a board
//! zaqaru's kernel runs, from `/proc/board`; `help` lists what to try;
//! `exit` ends the session. There is no shell behind it: these are the
//! things a bench with a probe on it is for, and nothing else runs.
//!
//! With `--watch` the board is a watch — the Pebble machine — and the
//! session is with it rather than with Humility: its buttons, its
//! touchscreen, and the world its firmware is told about over the
//! emulator's serial protocol (see `armv6m::pebble::protocol`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};

use crate::usage;

pub fn main(args: Vec<String>) -> ExitCode {
    let mut listen = "0.0.0.0:80".to_string();
    let mut probe = "127.0.0.1:3333".to_string();
    let mut humility = "humility".to_string();
    let mut archive = None;
    let mut watch = false;
    let mut round_2 = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let slot = match arg.as_str() {
            "--round-2" => {
                (watch, round_2) = (true, true);
                continue;
            }
            "--watch" => {
                watch = true;
                continue;
            }
            "--listen" => &mut listen,
            "--probe" => &mut probe,
            "--humility" => &mut humility,
            "--archive" => archive.insert(String::new()),
            _ => return usage(),
        };
        match args.next() {
            Some(value) => *slot = value,
            None => return usage(),
        }
    }
    let listener = match TcpListener::bind(&listen) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("zaqaru-m0: can't listen on {listen}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let status = || std::fs::read_to_string("/proc/board").ok();
    let mut door = FrontDoor::new(humility, archive, probe.clone(), Box::new(status));
    door.watch = watch;
    door.round_2 = round_2;
    if watch {
        println!("zaqaru-m0: a session with the watch on {listen}");
    } else {
        println!("zaqaru-m0: a humility session on {listen}, against the probe {probe}");
    }
    accept_requests(listener, Arc::new(door));
    ExitCode::SUCCESS
}

pub(crate) struct FrontDoor {
    humility: String,
    /// The archive Humility is run against: the one the bench started
    /// with, then whichever was last flashed.
    archive: Mutex<Option<String>>,
    /// The probe, as Humility is to reach it: `usb`, or a GDB server's
    /// address.
    probe: String,
    /// The probe has one debugger at a time, so Humility runs one at a time.
    one_at_a_time: Mutex<()>,
    /// The board's state, for `board`; `None` if there is none to ask.
    status: Box<dyn Fn() -> Option<String> + Send + Sync>,
    /// Whether the board is a watch, and the session with it.
    pub(crate) watch: bool,
    /// Whether it is the Round 2 itself, and not the emulator's board.
    pub(crate) round_2: bool,
}

impl FrontDoor {
    pub(crate) fn new(
        humility: String,
        archive: Option<String>,
        probe: String,
        status: Box<dyn Fn() -> Option<String> + Send + Sync>,
    ) -> FrontDoor {
        FrontDoor { humility, archive: Mutex::new(archive), probe, one_at_a_time: Mutex::new(()), status, watch: false, round_2: false }
    }
}

const BANNER: &str = "\
An STM32 Nucleo running Hubris, emulated in zaqaru's kernel, with a
debug probe on it and Humility attached through it.
Try `humility tasks`, or `help` for more.
";

const HELP: &str = "\
    humility tasks          the tasks, their state, and what each waits on
    humility tasks -s pong  a task's stack, unwound through its frames
    humility map            the memory each task can reach, from the archive
    humility readvar TICKS  a kernel variable, read live
    humility ringbuf        the ring buffers
    humility hiffy -l       the Idol interfaces hiffy can call
    humility hiffy -c UserLeds.led_toggle -a index=0
                            an IPC call made on the board: toggles the LED
    humility manifest       what the archive says was built
    humility flash -F       flash the archive's image onto the board, and
                            run it
    archives                the Hubris builds there are to flash
    flash NAME              make the board the part NAME was built for and
                            flash it — g031, g070, h753, Oxide's
                            gimletlet and psc, or one you uploaded (drop
                            an archive on the terminal)
    keys 1c 9c              scan codes on the board's keyboard, if it has
                            one: Enter, down and up; the page's screen
                            sends them as you type at it
    button                  press and release the Nucleo's user button,
                            PC13 on an H7's
    udp [PORT] TEXT         send TEXT to the board's UDP PORT (7, echo, if
                            none) from the host on its Ethernet cable,
                            and show what comes back — an H7's
    ping                    an ICMPv6 echo request to the board
    humility i2c -c 2 -p F --scan
                            the parts on I2C2: a TMP117 temperature sensor
                            at 0x48, an AT24C02 EEPROM at 0x50
    humility i2c -c 2 -p F -d 0x48 -r 0 -n 2
                            the TMP117's temperature, in 1/128 °C
    temperature C           what the TMP117 reads, in degrees Celsius
    humility spi -p 1 -w 0x9f,0,0,0 -r -n 4
                            the JEDEC ID of the W25Q80 flash on SPI1
    humility hiffy -c SpRot.status
                            the root of trust on SPI3, asked over sprot
    humility -p VID:PID …   the same against a probe connected from the
                            page — its USB panel, 'connect a USB
                            device…' — on real hardware
    clock                   the board's simulated time, its speed, and the
                            clocks RCC gives out
    speed X                 run simulated time at X times real time — 0.1,
                            1, 10 — or `speed max`: as fast as it can,
                            idle time skipped
    pause, resume           stop the board's time, and let it go
    advance D               move a paused board on by D — 10ms, 250us,
                            1000cycles — or `advance next`, to whatever
                            is due next
    board                   the board itself: state, time, LED, faults
    exit                    end the session
";

const WATCH_BANNER: &str = "\
A Pebble Round 2, as Pebble OS's own emulator board has it: a Cortex-M33
running the watch's firmware, emulated in zaqaru's kernel.
Click its screen and use the arrow keys, or touch it; here, try `press
select`, `notify`, or `pbl help` for its firmware's own console; `help`
for more.
";

const ROUND_2_TITLE: &[u8] = b"\x1b]0;Pebble Round 2 \xe2\x80\x94 Pebble OS on the watch's own chip\x07";

const ROUND_2_BANNER: &str = "\
A Pebble Round 2: its SF32LB52J, its sensors and its power chip, running
the firmware it ships with, emulated in zaqaru's kernel, and a phone it is
paired with over Bluetooth.
Click its screen and use the arrow keys, or touch it; here, try `press
select`, `notify Ada: The kettle is on`, `phone away` or `battery 20
charging`; `help` for more.
";

/// What a watch is worn with: its buttons, its screen and its battery.
const WATCH_HANDS: &str = "\
    press NAME [MS]         press a button — back, up, select or down — and
                            let it go after MS milliseconds (100 if not
                            said; 700 is a long press)
    button NAME down|up     hold a button, or let it go: what the page's
                            screen sends as you type at it — left is back,
                            right is select
    tap X Y                 touch a pixel and lift: opens a menu's row
    swipe X1 Y1 X2 Y2       drag a finger: up and down scroll, right is back
    touch X Y, touch up     put a finger down or move it, and lift it; the
                            watchface itself takes no touch, as on the
                            watch, so open the launcher first
    shake                   a tap on the watch itself, as a flick of the
                            wrist is: wakes the backlight
    battery PCT [charging]  what the battery says it holds, and whether the
                            charger is on
";

/// What a Round 2's own sensors measure, and what its phone does.
const ROUND_2_WORLD: &str = "\
    light LUX               how bright it is around a Round 2: its own
                            light sensor measures it
    motion X Y Z            which way up a Round 2 is held, in thousandths
                            of g: `0 0 1000` lies on a table
    phone on|off            the phone's Bluetooth, which the watch is
                            paired with: the launcher's Settings row shows
                            whether it is connected
    phone away|near         take the phone out of the watch's reach, or
                            bring it back: the watch finds it again itself
    phone pair, forget      pair with the watch anew, with its Settings,
                            Bluetooth, open — it shows a number, which its
                            top button accepts — or forget it
    notify [FROM: TEXT]     a notification, sent by the phone
    hours 12|24             the clock's style, as set on the phone
";

/// What goes on on either watch's phone.
const PHONE_LIFE: &str = "\
    music on|off|play|pause|next|previous, music volume PERCENT,
    music ARTIST - TITLE    the phone's player, which the watch's Music app
                            shows and works
    call NAME[, NUMBER]     a call, rung on the watch, which can answer or
                            decline it; call answer, call end: done here
    weather PLACE: NOW KIND HIGH LOW [KIND HIGH LOW]
                            for the Weather app: now and today, and tomorrow;
                            sun, partly, cloudy, rain, downpour, snow,
                            blizzard, sleet or other
    event IN FOR TITLE[ @ PLACE]
                            something in the calendar, so many minutes from
                            now and so long: on the timeline (down, from the
                            watchface), with a reminder ten minutes before
    say WORDS               something said near the watch, when it next
                            listens, or now if it does: a voice reply to a
                            notification (select, then Reply), a reminder,
                            or what an app asks for
    open APP, remove APP    of those the phone has installed
";

/// How one of those is written.
fn life_usage(verb: &str) -> &'static str {
    match verb {
        "music" => "music on, off, play, pause, next, previous, volume PERCENT, or ARTIST - TITLE",
        "call" => "call NAME[, NUMBER], and while there is a call, `call answer` or `call end`",
        "weather" => "weather PLACE: NOW KIND HIGH LOW [KIND HIGH LOW], as `weather Paris: 18 rain 21 12`; `help` has the kinds; the phone must know the time (`zone`)",
        "event" => "event IN FOR TITLE[ @ PLACE], as `event 15 30 Standup @ the kitchen`; the phone must know the time (`zone`)",
        "say" => "say WORDS: what is said near the watch, as `say on my way`",
        "open" => "open APP: one the phone has installed; `apps` says which",
        _ => "remove APP: one the phone has installed; `apps` says which",
    }
}

/// What the emulator board's firmware is told over its serial lines.
const EMULATOR_WORLD: &str = "\
    phone on|off            whether a phone is connected: the launcher's
                            Settings row shows it.
    hours 12|24             the clock's style, where the time is written
    notify                  a notification, as a phone sends one
    alarm                   an alarm, ringing
    pbl COMMAND             a line for the firmware's own console, and what
                            it says: `pbl help`, `pbl pebble version`,
                            `pbl pebble app list`
    qemu PROTOCOL HEX       any other frame of the emulator's serial
                            protocol: its number, and its payload — steps
                            (12), a timeline peek (10)
";

/// What either watch's phone does, and the board's clock.
const WATCH_BENCH: &str = "\
    zone MINUTES [NAME]     have the watch's phone set its clock and its
                            time zone: so many minutes east of UTC, and
                            its name — `zone -300 America/New_York` —
                            by which the firmware knows its daylight
                            saving. The page does, to your own
    apps                    the apps there are to install: the image's,
                            and any uploaded
    install NAME            have the watch's phone install an app — a
                            .pbw `apps` lists, or one you uploaded (drop
                            it on this terminal) — and the watch start it
    clock                   the board's simulated time, and its speed
    speed X                 run simulated time at X times real time — 0.1,
                            1, 10 — or `speed max`
    pause, resume           stop the watch's time, and let it go
    advance D               move a paused watch on by D — 10ms, 2s — or
                            `advance next`, to whatever is due next
    board                   the board itself: state, time, faults
    exit                    end the session
";

const WATCH_TITLE: &[u8] = b"\x1b]0;Pebble Round 2 \xe2\x80\x94 Pebble OS on its emulator board\x07";

const PROMPT: &[u8] = b"$ ";

/// What the session is, as a terminal's title: OSC 0, the escape a program
/// sets its window's title with, which a terminal shows and does not print.
const TITLE: &[u8] = b"\x1b]0;humility \xe2\x80\x94 Hubris on an STM32 Nucleo\x07";

pub(crate) fn accept_requests(listener: TcpListener, door: Arc<FrontDoor>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let door = door.clone();
        std::thread::spawn(move || {
            let _ = session(stream, &door);
        });
    }
}

/// One terminal: a line at a time until `exit` or the other end closes.
fn session(stream: TcpStream, door: &FrontDoor) -> std::io::Result<()> {
    // No read timeout: zaqaru's kernel refuses SO_RCVTIMEO outright, and a
    // session nobody types into costs one parked thread.
    let mut lines = BufReader::new(stream.try_clone()?);
    let mut out = stream;
    out.write_all(if door.round_2 { ROUND_2_TITLE } else if door.watch { WATCH_TITLE } else { TITLE })?;
    out.write_all(if door.round_2 { ROUND_2_BANNER } else if door.watch { WATCH_BANNER } else { BANNER }.as_bytes())?;
    out.write_all(PROMPT)?;
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line)? == 0 {
            break;
        }
        let words = split(line.trim());
        match words.first().map(String::as_str) {
            None => {}
            Some("exit" | "quit" | "logout") => break,
            Some("help") if door.watch => {
                let world = if door.round_2 { ROUND_2_WORLD } else { EMULATOR_WORLD };
                out.write_all([WATCH_HANDS, world, PHONE_LIFE, WATCH_BENCH].concat().as_bytes())?;
            }
            Some("help") => out.write_all(HELP.as_bytes())?,
            // A watch's buttons and screen, held and let go as the page
            // sends them: quiet, as typing is.
            Some(verb @ ("button" | "touch" | "qemu")) if words.len() > 1 => {
                if let Err(why) = tell(&format!("{verb} {}", words[1..].join(" "))) {
                    out.write_all(format!("{why}\n").as_bytes())?;
                }
            }
            Some(verb @ ("press" | "tap" | "swipe" | "shake" | "battery" | "phone" | "hours" | "notify" | "alarm" | "zone" | "pbl" | "apps" | "install" | "open" | "remove" | "music" | "call" | "weather" | "event" | "say" | "light" | "motion")) if door.watch => {
                let said = match if door.round_2 { round_2_command(verb, &words[1..]) } else { watch_command(verb, &words[1..]) } {
                    Ok(said) => said,
                    Err(why) => why,
                };
                out.write_all(format!("{said}\n").as_bytes())?;
            }
            Some("board") => match (door.status)() {
                Some(status) => out.write_all(status.as_bytes())?,
                None => out.write_all(b"no board answered\n")?,
            },
            Some("humility") => door.humility(&words[1..], &out)?,
            Some("archives") => out.write_all(door.archives().as_bytes())?,
            Some("upload") => match (words.get(1), words.get(2).and_then(|n| n.parse::<usize>().ok())) {
                (Some(name), Some(size)) if size <= UPLOAD_LIMIT => {
                    let mut bytes = vec![0u8; size];
                    lines.read_exact(&mut bytes)?;
                    out.write_all(upload(name, &bytes).as_bytes())?;
                    // An app dropped on a watch's bench is for the watch.
                    if door.watch && name.ends_with(".pbw") {
                        let said = install(name).unwrap_or_else(|why| why);
                        out.write_all(format!("{said}\n").as_bytes())?;
                    }
                }
                _ => out.write_all(format!("upload NAME SIZE, then SIZE bytes; at most {} MiB\n", UPLOAD_LIMIT >> 20).as_bytes())?,
            },
            Some("button") => {
                // B1 on a Nucleo-144: PC13, pulled down, high while held.
                let pressed = ["pin PC13 high\n", "pin PC13 low\n"].iter().all(|line| std::fs::write("/dev/board", line).is_ok());
                out.write_all(if pressed { b"pressed and released B1\n" } else { b"the board has no button to press\n" })?
            }
            Some("udp") => {
                let (port, text) = match words.get(1).and_then(|w| w.parse::<u16>().ok()) {
                    Some(port) => (port, words[2..].join(" ")),
                    None => (7, words[1..].join(" ")),
                };
                door.network(&format!("udp {port} {text}\n"), &out)?
            }
            Some("ping") => door.network("ping\n", &out)?,
            // Scan codes for a board's keyboard, as the page sends them a
            // key at a time: quiet, as typing is.
            Some("keys") => {
                if std::fs::write("/dev/board", format!("keys {}\n", words[1..].join(" "))).is_err() {
                    out.write_all(b"keys HEX: scan codes, for a board with a keyboard\n")?;
                }
            }
            // The words the page made out of what the watch heard: the same.
            Some("heard") if door.watch => {
                if tell(&format!("phone heard {}", words[1..].join(" "))).is_err() {
                    out.write_all(b"heard SESSION WORDS: what the watch heard, if it waits to be told\n")?;
                }
            }
            // From an app's JavaScript half, which the page runs, to the app:
            // quiet too, as what comes of it is told the page by the phone.
            Some("message") if door.watch => {
                if std::fs::write("/dev/board", format!("phone message {}\n", words[1..].join(" "))).is_err() {
                    out.write_all(b"message UUID NUMBER HEX: a message for the app running, a dictionary\n")?;
                }
            }
            Some(verb @ ("speed" | "pause" | "resume" | "advance")) => {
                let line = format!("{verb} {}\n", words[1..].join(" "));
                if std::fs::write("/dev/board", line).is_err() {
                    out.write_all(b"the board would not; `help` says what it takes\n")?;
                }
                out.write_all(door.clock().as_bytes())?;
            }
            Some("clock") => out.write_all(door.clock().as_bytes())?,
            Some("temperature") => {
                let line = format!("temperature {}\n", words.get(1).map_or("", String::as_str));
                match std::fs::write("/dev/board", line) {
                    Ok(()) => out.write_all(format!("the TMP117 now reads {} °C\n", words[1]).as_bytes())?,
                    Err(_) => out.write_all(b"temperature C: degrees Celsius, for a board with a TMP117\n")?,
                }
            }
            Some("flash") => match words.get(1) {
                Some(name) => door.flash(name, &out)?,
                None => out.write_all(b"flash NAME: an archive `archives` lists, or one uploaded\n")?,
            },
            Some(other) => out.write_all(format!("{other}: not here — this bench runs humility, board, clock, speed, pause, resume, advance, button, keys, udp, ping, temperature, flash, help and exit\n").as_bytes())?,
        }
        out.write_all(PROMPT)?;
    }
    out.shutdown(Shutdown::Both)
}

/// A line for the board, through `/dev/board`. What it refuses it says why
/// on the console; here, only that it did.
fn tell(line: &str) -> Result<(), String> {
    std::fs::write("/dev/board", format!("{line}\n")).map_err(|_| format!("the board would not `{line}`; is it a watch?"))
}

/// What a watch is told about the world, as a line for the board: a frame
/// of the emulator's serial protocol, its payload in hex.
fn frame_for(verb: &str, args: &[String]) -> Result<String, String> {
    use armv6m::pebble::protocol::*;
    let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let on = |what: &str| match args.first().map(String::as_str) {
        Some("on") => Ok(1u8),
        Some("off") => Ok(0),
        _ => Err(format!("{verb} on|off: {what}")),
    };
    let number = |n: usize, most: u32, usage: &str| {
        args.get(n).and_then(|text| text.parse::<u32>().ok()).filter(|&value| value <= most).ok_or_else(|| usage.to_string())
    };
    let (protocol, payload) = match verb {
        // A tap on the Z axis, toward the wearer.
        "shake" => (TAP, vec![2, 1]),
        "battery" => {
            let percent = number(0, 100, "battery PCT [charging]: 0 to 100")?;
            (BATTERY, vec![percent as u8, u8::from(args.get(1).is_some_and(|word| word == "charging"))])
        }
        "phone" => (BLUETOOTH, vec![on("whether a phone is connected")?]),
        "hours" => match args.first().map(String::as_str) {
            Some("24") => (TIME_FORMAT, vec![1]),
            Some("12") => (TIME_FORMAT, vec![0]),
            _ => return Err("hours 12|24: the clock's style".into()),
        },
        _ => return Err(format!("{verb}: not something a watch is told")),
    };
    Ok(format!("qemu {protocol} {}", hex(&payload)))
}

/// One of a watch's commands that is more than a line for the board: what
/// it did, or why it could not.
fn watch_command(verb: &str, args: &[String]) -> Result<String, String> {
    let pixel = |n: usize| args.get(n).and_then(|text| text.parse::<i32>().ok());
    match verb {
        "press" => {
            let name = args.first().ok_or("press NAME [MS]: back, up, select or down")?;
            let ms = match args.get(1) {
                Some(ms) => ms.parse::<u64>().ok().filter(|&ms| ms <= 10_000).ok_or("press NAME [MS]: at most 10000 milliseconds")?,
                None => 100,
            };
            tell(&format!("play 0 button {name} down, {ms} button {name} up"))?;
            let_run(ms);
            Ok(format!("pressed {name} for {ms} ms"))
        }
        "tap" => {
            let (Some(x), Some(y)) = (pixel(0), pixel(1)) else { return Err("tap X Y: a pixel of the screen".into()) };
            tell(&format!("play 0 touch {x} {y}, 80 touch up"))?;
            let_run(80);
            Ok(format!("tapped ({x}, {y})"))
        }
        "swipe" => {
            let (Some(x1), Some(y1), Some(x2), Some(y2)) = (pixel(0), pixel(1), pixel(2), pixel(3)) else {
                return Err("swipe X1 Y1 X2 Y2: from one pixel to another".into());
            };
            const STEPS: i32 = 12;
            const EACH: i32 = 16;
            let moves = (0..=STEPS).map(|step| format!("{} touch {} {}", step * EACH, x1 + (x2 - x1) * step / STEPS, y1 + (y2 - y1) * step / STEPS));
            let up = (STEPS + 1) * EACH;
            tell(&format!("play {}, {up} touch up", moves.collect::<Vec<_>>().join(", ")))?;
            let_run(up as u64);
            Ok(format!("swiped from ({x1}, {y1}) to ({x2}, {y2})"))
        }
        // The firmware starts out believing a phone is there while showing
        // none, and only acts on a change: so it is told there is none
        // first, which it shows already.
        "phone" if args.first().is_some_and(|word| word == "on") => {
            tell(&frame_for(verb, &["off".to_string()])?)?;
            tell(&frame_for(verb, args)?)?;
            Ok("told the watch: phone on".to_string())
        }
        "notify" => typed("pebble notif test").map(|said| said + "\na notification, as a phone sends one: swipe it up and down, and back dismisses it"),
        "alarm" => typed("pebble alarm").map(|said| said + "\nan alarm, ringing: up snoozes it, and down dismisses it"),
        "pbl" if args.is_empty() => Err("pbl COMMAND: a line for the firmware's own console; `pbl help` lists its commands".into()),
        "pbl" => typed(&args.join(" ")),
        "zone" => {
            let minutes = args.first().and_then(|text| text.parse::<i64>().ok()).filter(|minutes| minutes.abs() <= 16 * 60);
            let minutes = minutes.ok_or("zone MINUTES [NAME]: how far east of UTC the watch is, from -960 to 960, and the zone's name: `zone -300 America/New_York`")?;
            let name = args.get(1).map_or("", String::as_str);
            if args.len() > 2 || name.len() > 63 || !name.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c)) {
                return Err(format!("zone: `{}` is not a time zone's name, as `America/New_York` is", args[1..].join(" ")));
            }
            phone(&format!("phone zone {minutes} {name}"), "the time")
        }
        "light" | "motion" => {
            tell(&format!("{verb} {}", args.join(" ")))?;
            Ok(format!("the watch's {verb} is {}", args.join(" ")))
        }
        "music" | "call" | "weather" | "event" | "open" | "remove" | "say" => {
            let about = match verb {
                "say" => "hears",
                "event" => "the event",
                "open" | "remove" => "the app",
                about => about,
            };
            let line = args.join(" ").replace(['\n', '\r'], " ");
            phone(&format!("phone {verb} {line}"), about).map_err(|why| if why.starts_with("the board would not") { life_usage(verb).into() } else { why })
        }
        "apps" => Ok(apps()),
        "install" => match args {
            [name] => install(name),
            _ => Err("install NAME: an app `apps` lists, or one uploaded".into()),
        },
        _ => {
            tell(&frame_for(verb, args)?)?;
            Ok(format!("told the watch: {verb} {}", args.join(" ")).trim_end().to_string())
        }
    }
}

/// The same for a Round 2, whose shipped firmware has no console to type
/// at: what reaches it from outside comes from its phone, by radio.
fn round_2_command(verb: &str, args: &[String]) -> Result<String, String> {
    const PHONE: &str = "phone on|off|away|near|pair|forget: its Bluetooth, on or off; in the watch's reach or out of it; to pair with the watch again, or forget it";
    match (verb, args) {
        ("phone", [what]) if matches!(what.as_str(), "on" | "off" | "away" | "near" | "forget") => {
            tell(&format!("phone {what}"))?;
            Ok(match what.as_str() {
                "on" | "off" => format!("the phone's Bluetooth is {what}"),
                "forget" => "the phone has forgotten the watch, which has not forgotten it: its Settings, Bluetooth, can".to_string(),
                _ => format!("the phone is {}", if what == "near" { "near the watch" } else { "out of the watch's reach, as it notices in a few seconds" }),
            })
        }
        ("phone", [what]) if what == "pair" => {
            tell("phone pair")?;
            for _ in 0..200 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if let Some(line) = console_now()?.lines().find(|line| line.starts_with("phone: pairing: ")) {
                    return Ok(line.to_string());
                }
            }
            Err("the phone does not find the watch, which takes a new one only with its Settings, Bluetooth, open".into())
        }
        ("phone", _) => Err(PHONE.into()),
        ("hours", [hours]) if hours == "12" || hours == "24" => phone(&format!("phone hours {hours}"), "clock"),
        ("hours", _) => Err("hours 12|24: the clock's style".into()),
        ("notify", []) => phone("phone notify Ada: The kettle is on", "notification"),
        ("notify", words) => phone(&format!("phone notify {}", words.join(" ").replace(['\n', '\r'], " ")), "notification"),
        ("alarm" | "pbl", _) => Err(format!("{verb}: a Round 2's shipped firmware has no console to type at{}", if verb == "alarm" { "; its Alarms app sets one" } else { "" })),
        _ => watch_command(verb, args),
    }
}

/// How long the board has run, in milliseconds of its own time.
fn board_ms(status: &str) -> Option<f64> {
    let line = status.lines().find_map(|line| line.strip_prefix("time "))?;
    line.split_whitespace().next()?.parse::<f64>().ok().map(|seconds| seconds * 1000.0)
}

/// Waits until the board has run `ms` more of its own milliseconds, and so
/// done what it was told to `play` in them. One that stands still is not
/// waited for.
fn let_run(ms: u64) {
    let sleep = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));
    let now = || console_now().ok().and_then(|status| board_ms(&status));
    let Some(from) = now() else { return sleep(ms) };
    sleep(ms);
    let (mut seen, mut still) = (from, 0);
    while let Some(at) = now() {
        still = if at > seen { 0 } else { still + 1 };
        seen = at;
        if at >= from + ms as f64 || still > 200 {
            return;
        }
        sleep(5);
    }
}

/// The lines a watch's firmware has finished on its console, as the
/// board's status numbers them: `console #12 pbl> help`.
fn console_lines(status: &str) -> Vec<(u64, &str)> {
    status
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("console #")?;
            let (number, text) = rest.split_once(' ').unwrap_or((rest, ""));
            Some((number.parse().ok()?, text))
        })
        .collect()
}

fn console_now() -> Result<String, String> {
    std::fs::read_to_string("/proc/board").map_err(|_| "no board answered".to_string())
}

/// Types a line at the firmware's console and answers what the console
/// said for it: the line as the firmware echoed it, what its command
/// printed, and whatever the firmware logged meanwhile. It waits for the
/// console to fall quiet, and for no more than three seconds.
fn typed(line: &str) -> Result<String, String> {
    let wait = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));
    let last = |status: &str| console_lines(status).last().map_or(0, |&(number, _)| number);
    let before = last(&console_now()?);
    let hex: String = line.bytes().chain([b'\r']).map(|byte| format!("{byte:02x}")).collect();
    tell(&format!("uart console {hex}"))?;
    let (mut seen, mut quiet) = (before, 0);
    for _ in 0..60 {
        wait(50);
        let now = last(&console_now()?);
        quiet = if now == seen { quiet + 1 } else { 0 };
        seen = now;
        if seen > before && quiet >= 4 {
            break;
        }
    }
    let status = console_now()?;
    let said: String = console_lines(&status).iter().filter(|&&(number, _)| number > before).map(|&(_, text)| format!("{text}\n")).collect();
    if said.is_empty() {
        return Err("the watch's console said nothing: is the watch running, and up?".into());
    }
    Ok(said.trim_end().to_string())
}

/// What has come of what the watch's phone was asked, as the board's
/// status numbers it: `phone #3 installed Bench: …`.
fn phone_outcomes(status: &str) -> Vec<(u64, &str)> {
    status
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("phone #")?;
            let (number, text) = rest.split_once(' ')?;
            Some((number.parse().ok()?, text))
        })
        .collect()
}

/// Asks something of the watch's phone — a line for the board — and
/// answers what came of it: the first outcome since that is `about` it, as
/// the phone may have been asked something else before. The phone waits for
/// the firmware to be up, and an app is a few hundred frames, each
/// acknowledged: so for two minutes.
fn phone(line: &str, about: &str) -> Result<String, String> {
    let last = |status: &str| phone_outcomes(status).last().map_or(0, |&(number, _)| number);
    let before = last(&console_now()?);
    tell(line)?;
    for _ in 0..1200 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let status = console_now()?;
        if let Some(&(_, outcome)) = phone_outcomes(&status).iter().find(|&&(number, outcome)| number > before && outcome.contains(about)) {
            return if outcome.starts_with("could not") { Err(format!("the phone {outcome}")) } else { Ok(format!("the phone {outcome}")) };
        }
    }
    Err("the watch's phone has not finished: `board` says how far it has got".into())
}

/// Where the image's own apps are.
const APPS: &str = "/apps";

/// The apps there are to install, by the names `install` takes.
fn apps() -> String {
    let mut out = String::new();
    for (directory, whose) in [(APPS, "the image's"), (UPLOADS, "uploaded")] {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".pbw"))
            .collect();
        names.sort();
        for name in names {
            let app = std::fs::read(format!("{directory}/{name}")).map_err(|e| e.to_string()).and_then(|pbw| armv6m::phone::App::from_pbw(&pbw, &armv6m::phone::ROUND_2_PLATFORMS));
            let what = match app {
                Ok(app) => format!("{}, {} bytes", app.name, app.size()),
                Err(why) => why,
            };
            out += &format!("{:<20} {whose}: {what}\n", name.trim_end_matches(".pbw"));
        }
    }
    if out.is_empty() {
        return "no apps: drop a .pbw on this terminal".into();
    }
    if let Some(installed) = console_now().unwrap_or_default().lines().find_map(|line| line.strip_prefix("phone: has installed ")) {
        out += &format!("on the watch: {installed}\n");
    }
    out.trim_end().to_string()
}

/// Has the watch's phone install an app, by name: an uploaded one's, or
/// one of the image's, with `.pbw` or without.
fn install(name: &str) -> Result<String, String> {
    if name.contains('/') || name.starts_with('.') {
        return Err(format!("install: `{name}` is not an app's name; `apps` lists them"));
    }
    let path = [UPLOADS, APPS]
        .iter()
        .flat_map(|directory| [format!("{directory}/{name}"), format!("{directory}/{name}.pbw")])
        .find(|path| std::path::Path::new(path).is_file())
        .ok_or_else(|| format!("install: no app `{name}`; `apps` lists them"))?;
    // Read here first, for what is wrong with it said plainly.
    let pbw = std::fs::read(&path).map_err(|e| format!("install: {path}: {e}"))?;
    armv6m::phone::App::from_pbw(&pbw, &armv6m::phone::ROUND_2_PLATFORMS).map_err(|why| format!("install: {name}: {why}"))?;
    phone(&format!("phone install {path}"), "install")
}

impl FrontDoor {
    /// Runs Humility with `args`, its output going straight into the
    /// session, so it arrives as Humility prints it.
    fn humility(&self, args: &[String], out: &TcpStream) -> std::io::Result<()> {
        self.run_humility(args, out).map(|_| ())
    }

    /// The same, answering whether Humility succeeded.
    fn run_humility(&self, args: &[String], out: &TcpStream) -> std::io::Result<bool> {
        let _turn = self.one_at_a_time.lock().unwrap_or_else(|e| e.into_inner());
        let mut command = Command::new(&self.humility);
        command
            .args(args)
            .env("HUMILITY_PROBE", match self.probe.as_str() {
                "usb" => format!("{:04x}:{:04x}", armv6m::cmsis_dap::VENDOR_ID, armv6m::cmsis_dap::PRODUCT_ID),
                address => format!("gdb:{address}"),
            })
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(out.try_clone()?)))
            .stderr(Stdio::from(OwnedFd::from(out.try_clone()?)));
        if let Some(archive) = &*self.archive.lock().unwrap_or_else(|e| e.into_inner()) {
            command.env("HUMILITY_ARCHIVE", archive);
        }
        let mut out = out;
        match command.status() {
            Ok(status) if status.success() => Ok(true),
            Ok(status) => out.write_all(format!("({status})\n").as_bytes()).map(|()| false),
            Err(e) => out.write_all(format!("can't run {}: {e}\n", self.humility).as_bytes()).map(|()| false),
        }
    }
}

/// Where the image's own archives are, and where uploaded ones go.
const ARCHIVES: &str = "/hubris/archives";
const UPLOADS: &str = "/uploads";
/// The largest archive `upload` takes.
const UPLOAD_LIMIT: usize = 16 << 20;

/// Saves an uploaded archive under [`UPLOADS`], by its base name alone, and
/// says what happened.
fn upload(name: &str, bytes: &[u8]) -> String {
    let name: String = name
        .rsplit('/')
        .next()
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect();
    if name.is_empty() || name.starts_with('.') {
        return "upload: name the archive\n".into();
    }
    let path = format!("{UPLOADS}/{name}");
    // Hubris writes its archives with bzip2, which Humility then reads
    // again for every command; stored, it reads them in half the time.
    let repacked = armv6m::zip::has_bzip2(bytes).then(|| armv6m::zip::repack(bytes, armv6m::zip::Packing::Stored)).flatten();
    let bytes = repacked.as_deref().unwrap_or(bytes);
    match std::fs::create_dir_all(UPLOADS).and_then(|()| std::fs::write(&path, bytes)) {
        Ok(()) if name.ends_with(".pbw") => format!("uploaded {name}, {} bytes — `install {name}` puts it on the watch\n", bytes.len()),
        Ok(()) => format!("uploaded {name}, {} bytes — `flash {name}` puts it on the board\n", bytes.len()),
        Err(e) => format!("upload: {path}: {e}\n"),
    }
}

/// The board a Hubris archive was built for: `board = "…"` in its
/// `app.toml`.
fn board_of(app_toml: &str) -> Option<&str> {
    toml_string(app_toml, "board")
}

/// The app an archive is: `name = "…"` in its `app.toml`.
fn app_of(app_toml: &str) -> Option<&str> {
    toml_string(app_toml, "name")
}

/// A top-level `key = "…"`, before the first table.
fn toml_string<'a>(app_toml: &'a str, key: &str) -> Option<&'a str> {
    let line = app_toml
        .lines()
        .take_while(|line| !line.trim_start().starts_with('['))
        .find(|line| line.split_once('=').is_some_and(|(k, _)| k.trim() == key))?;
    let value = line.split_once('=')?.1.trim();
    value.strip_prefix('"')?.split('"').next()
}

/// The parts a board has on its buses that its Hubris expects, as board
/// file lines; `None` for a board the bench's own wiring is (a Nucleo).
/// A Gimletlet's KSZ8463 NIC and RoT; a PSC's KSZ8463, FRAM, RoT and
/// temperature sensor.
fn wiring(board: &str) -> Option<&'static [&'static str]> {
    match board {
        "gimletlet-2" => Some(&["spi SPI3 PA15 rot PD0", "spi SPI4 PE11 ksz8463"]),
        "psc-b" | "psc-c" => {
            Some(&["spi SPI2 PI0 ksz8463", "spi SPI2 PB12 mb85rs64t", "spi SPI4 PE4 rot PE3", "i2c I2C2 0x48 tmp117"])
        }
        _ => None,
    }
}

/// A board's LEDs, as the board's own `leds` command takes them, where they
/// are not its part's Nucleo's: a Gimletlet's four on PG2 to PG5, a PSC's
/// one on PA3.
fn leds(board: &str) -> Option<&'static str> {
    match board {
        "gimletlet-1" | "gimletlet-2" => Some("PG2 high green, PG3 high green, PG4 high green, PG5 high green"),
        "psc-b" | "psc-c" => Some("PA3 high green"),
        _ => None,
    }
}

/// What a board drives on its own pins that its Hubris reads at startup:
/// the straps that say which revision it is. A PSC's are PG0 to PG2, which
/// its startup reads and asserts on.
fn straps(board: &str) -> &'static [&'static str] {
    match board {
        "psc-b" => &["pin PG0 high", "pin PG1 low", "pin PG2 low"],
        "psc-c" => &["pin PG0 low", "pin PG1 high", "pin PG2 low"],
        _ => &[],
    }
}

/// The part a Hubris archive was built for, from the `chip: Some("…")` its
/// `img/flash.ron` says.
fn part_of(flash_ron: &str) -> Option<&str> {
    let after = flash_ron.split("Some(\"").nth(1)?;
    Some(&after[..after.find('"')?])
}

impl FrontDoor {
    /// The archives there are to flash: the image's, and any uploaded.
    fn archives(&self) -> String {
        let mut out = String::new();
        for directory in [ARCHIVES, UPLOADS] {
            let Ok(entries) = std::fs::read_dir(directory) else { continue };
            let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            for name in names.iter().filter(|n| n.ends_with(".zip")) {
                // What it is, from its own `app.toml`: the app, and the board.
                let bytes = std::fs::read(format!("{directory}/{name}")).unwrap_or_default();
                let app_toml = armv6m::zip::entry(&bytes, "app.toml")
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                let (app, board) = (app_of(&app_toml).unwrap_or("-"), board_of(&app_toml).unwrap_or("-"));
                out += &format!("    {:<14} {app:<30} {board:<18} {directory}/{name}\n", name.trim_end_matches(".zip"));
            }
        }
        let current = self.archive.lock().unwrap_or_else(|e| e.into_inner()).clone();
        out += &format!("on the board: {}\n", current.as_deref().unwrap_or("nothing named"));
        out
    }

    /// An archive by name — `g070`, `g070.zip`, an uploaded one's name — or
    /// by path.
    fn find(name: &str) -> Option<String> {
        if name.contains('/') {
            return std::path::Path::new(name).is_file().then(|| name.to_string());
        }
        let file = if name.ends_with(".zip") { name.to_string() } else { format!("{name}.zip") };
        [UPLOADS, ARCHIVES].iter().map(|d| format!("{d}/{file}")).find(|p| std::path::Path::new(p).is_file())
    }

    /// Sends a frame from the host on the board's cable, by a `/dev/board`
    /// command, and shows what the host hears in the next few seconds: the
    /// `heard #N` lines of the board's state it had not shown before.
    fn network(&self, command: &str, out: &TcpStream) -> std::io::Result<()> {
        let mut out = out;
        let heard = |status: Option<String>| -> Vec<String> {
            status.unwrap_or_default().lines().filter(|l| l.starts_with("heard #")).map(str::to_string).collect()
        };
        let before = heard((self.status)());
        if let Err(e) = std::fs::write("/dev/board", command) {
            return out.write_all(format!("the board would not: {e}\n").as_bytes());
        }
        let started = std::time::Instant::now();
        let mut shown = 0;
        while started.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let new: Vec<String> = heard((self.status)()).into_iter().filter(|l| !before.contains(l)).collect();
            for line in &new[shown.min(new.len())..] {
                let line = line.split_once(' ').map_or(line.as_str(), |(_, rest)| rest).trim_start();
                let line = line.split_once(' ').map_or(line, |(_, rest)| rest).trim_start();
                out.write_all(format!("{line}\n").as_bytes())?;
            }
            shown = shown.max(new.len());
            // A reply has come; give a moment for more, then stop.
            if shown > 0 && started.elapsed() > std::time::Duration::from_millis(1500) {
                break;
            }
        }
        if shown == 0 {
            out.write_all(b"nothing came back\n")?;
        }
        Ok(())
    }

    /// The board's clock: the lines of its state about time.
    fn clock(&self) -> String {
        let status = (self.status)().unwrap_or_default();
        let lines: String = status
            .lines()
            .filter(|line| ["state", "time", "speed", "clocks"].iter().any(|key| line.starts_with(key)))
            .map(|line| format!("{line}\n"))
            .collect();
        if lines.is_empty() { "no board answered\n".to_string() } else { lines }
    }

    /// `flash NAME`: the board becomes the part the archive was built for,
    /// erased, and Humility flashes the archive onto it — `humility flash`,
    /// as on a desk — and is pointed at it from then on.
    fn flash(&self, name: &str, out: &TcpStream) -> std::io::Result<()> {
        let mut out = out;
        let Some(archive) = Self::find(name) else {
            return out.write_all(format!("flash: no archive `{name}`; `archives` lists them\n").as_bytes());
        };
        // Read from the archive itself: `img/flash.ron` names the part, and
        // `app.toml` the board.
        let bytes = std::fs::read(&archive).unwrap_or_default();
        let text = |name: &str| {
            armv6m::zip::entry(&bytes, name).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
        };
        let (flash_ron, app_toml) = (text("img/flash.ron"), text("app.toml"));
        let Some(part) = part_of(&flash_ron) else {
            return out.write_all(format!("flash: {archive} does not say what part it is for\n").as_bytes());
        };
        let board = board_of(&app_toml).unwrap_or("");
        let parts = wiring(board);
        let _ = std::fs::write("/dev/board", if parts.is_some() { "unwire\n" } else { "rewire\n" });
        if let Err(e) = std::fs::write("/dev/board", format!("part {part}\n")) {
            return out.write_all(format!("flash: the board would not become an {part}: {e}\n").as_bytes());
        }
        out.write_all(format!("the board is now an {part}, erased; flashing {archive}\n").as_bytes())?;
        if !board.is_empty() {
            let _ = std::fs::write("/dev/board", format!("name {board}\n"));
        }
        if let Some(leds) = leds(board) {
            let _ = std::fs::write("/dev/board", format!("leds {leds}\n"));
        }
        if let Some(parts) = parts {
            for line in parts {
                if let Err(e) = std::fs::write("/dev/board", format!("wire {line}\n")) {
                    out.write_all(format!("flash: {board}'s `{line}`: {e}\n").as_bytes())?;
                }
            }
            out.write_all(format!("{board}'s parts: {}\n", parts.join("; ")).as_bytes())?;
        }
        let straps = straps(board);
        if !straps.is_empty() && straps.iter().all(|line| std::fs::write("/dev/board", format!("{line}\n")).is_ok()) {
            out.write_all(format!("{board}'s straps: {}\n", straps.join(", ")).as_bytes())?;
        }
        let previous = self.archive.lock().unwrap_or_else(|e| e.into_inner()).replace(archive.clone());
        let flashed = self.run_humility(&["flash".to_string()], out)?;
        if flashed {
            let _ = std::fs::write("/dev/board", format!("image {archive}\n"));
        } else {
            *self.archive.lock().unwrap_or_else(|e| e.into_inner()) = previous;
        }
        Ok(())
    }
}

/// A line's words: split at whitespace, with `'…'` and `"…"` holding
/// spaces together, as a shell would for the arguments Humility takes.
fn split(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::{console_lines, frame_for, split};

    #[test]
    fn a_gesture_is_paced_by_the_time_the_board_says() {
        let status = "state running\ntime 12.345678 s simulated, speed 1×, managing 0.250× the container's; nothing due\n";
        assert_eq!(super::board_ms(status), Some(12345.678));
        assert_eq!(super::board_ms("state running\n"), None);
    }

    #[test]
    fn an_archive_says_its_board_in_app_toml() {
        assert_eq!(super::board_of("name = \"psc-c-dev\"\nboard = \"psc-c\"\n"), Some("psc-c"));
        assert_eq!(super::board_of("name = \"x\"\n"), None);
        assert_eq!(super::app_of("name = \"psc-c-dev\"\nboard = \"psc-c\"\n[kernel]\nname = \"psc\"\n"), Some("psc-c-dev"));
        assert_eq!(super::app_of("[kernel]\nname = \"psc\"\n"), None);
        assert_eq!(super::straps("psc-c").len(), 3);
    }

    #[test]
    fn an_archive_says_its_part_in_flash_ron() {
        assert_eq!(super::part_of("(\n    chip: Some(\"STM32G070RBTx\"),\n)\n"), Some("STM32G070RBTx"));
        assert_eq!(super::part_of("(chip: None)"), None);
    }

    #[test]
    fn what_a_watch_is_told_is_a_frame_s_protocol_and_payload() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(frame_for("battery", &args(&["80", "charging"])).unwrap(), "qemu 5 5001");
        assert_eq!(frame_for("battery", &args(&["15"])).unwrap(), "qemu 5 0f00");
        assert!(frame_for("battery", &args(&["101"])).is_err());
        assert_eq!(frame_for("shake", &[]).unwrap(), "qemu 2 0201");
        assert_eq!(frame_for("phone", &args(&["off"])).unwrap(), "qemu 3 00");
        assert_eq!(frame_for("hours", &args(&["24"])).unwrap(), "qemu 9 01");
        assert!(frame_for("phone", &args(&["maybe"])).is_err());
        // A heart rate has no command: this watch has no monitor.
        assert!(frame_for("heartrate", &args(&["72"])).is_err());
        let status = "faults      0\nconsole #9 pbl> help\nconsole #10 Commands:\nconsole #11   fs  File system\nconsole #12 \n";
        assert_eq!(console_lines(status), [(9, "pbl> help"), (10, "Commands:"), (11, "  fs  File system"), (12, "")]);
    }

    #[test]
    fn a_line_splits_as_a_shell_would() {
        assert_eq!(split("humility tasks -s pong"), ["humility", "tasks", "-s", "pong"]);
        assert_eq!(split("  hiffy -c 'UserLeds.led_toggle' -a \"index=0\" "), ["hiffy", "-c", "UserLeds.led_toggle", "-a", "index=0"]);
        assert_eq!(split("say 'two words' ''"), ["say", "two words", ""]);
        assert!(split("   ").is_empty());
    }
}
