// The panel on the board's LTDC, drawn, and a keyboard for the board.
//
// What it reads, from the board's store: `board/display/{since}`, which
// answers the frame the panel shows only when it has been shown one since
// the count asked with, so a page that asks as often as it can draws each
// frame once and otherwise costs a few bytes. A frame comes as palette
// indices and the palette, when one L8 layer covers the panel — Doom's
// case, a byte a pixel — or as RGB.
//
// Live, the frames come without asking: the worker sends each as a slice
// shows it (see `pushed`), and the asking above is only for an instant
// stood at, or a board the worker has not sent one for lately.
//
// What it writes: keys. While the screen has the focus, each key going
// down or up is its scan code, set 1, as an AT keyboard sends it — the make
// code, the break code with the top bit set, and 0xe0 before the keys the
// AT added — sent as a `keys` line on a session of the bench's front door,
// which hands it to the board's keyboard USART. So what is typed is input
// the container records like any other, and the board replays it.
//
// And the mouse, on the same line, once a click on the screen has locked
// the pointer to it: a packet of three bytes, 0xf0 with the buttons held
// in its low bits (left, right, middle), then how far it moved across and
// up, each a signed byte (see the Doom task's port). Scan codes never
// begin 0xf0 to 0xf7, so the board tells the two apart. Movement is sent
// at most every `MOUSE_MS`, what a packet could not carry kept for the
// next, so a fast flick is not three bytes a pixel down a 115200-baud line.
//
// A watch — the Pebble machine, which says it is one with its frames — is
// drawn the shape it is, with its buttons beside it, and takes neither a
// keyboard's scan codes nor a mouse's packets: the arrow keys are its four
// buttons (left is back, right is select), held while the key is, as
// `button NAME down` and `up` lines; and a pointer on its screen is a
// finger, `touch X Y` as it goes down and moves, `touch up` as it lifts.

/// KeyboardEvent.code to set 1 scan codes, extended ones as two bytes.
const SCAN_CODES = {
  Escape: [0x01], Digit1: [0x02], Digit2: [0x03], Digit3: [0x04], Digit4: [0x05], Digit5: [0x06],
  Digit6: [0x07], Digit7: [0x08], Digit8: [0x09], Digit9: [0x0a], Digit0: [0x0b], Minus: [0x0c],
  Equal: [0x0d], Backspace: [0x0e], Tab: [0x0f], KeyQ: [0x10], KeyW: [0x11], KeyE: [0x12],
  KeyR: [0x13], KeyT: [0x14], KeyY: [0x15], KeyU: [0x16], KeyI: [0x17], KeyO: [0x18], KeyP: [0x19],
  BracketLeft: [0x1a], BracketRight: [0x1b], Enter: [0x1c], ControlLeft: [0x1d], KeyA: [0x1e],
  KeyS: [0x1f], KeyD: [0x20], KeyF: [0x21], KeyG: [0x22], KeyH: [0x23], KeyJ: [0x24], KeyK: [0x25],
  KeyL: [0x26], Semicolon: [0x27], Quote: [0x28], Backquote: [0x29], ShiftLeft: [0x2a],
  Backslash: [0x2b], KeyZ: [0x2c], KeyX: [0x2d], KeyC: [0x2e], KeyV: [0x2f], KeyB: [0x30],
  KeyN: [0x31], KeyM: [0x32], Comma: [0x33], Period: [0x34], Slash: [0x35], ShiftRight: [0x36],
  AltLeft: [0x38], Space: [0x39], CapsLock: [0x3a], F1: [0x3b], F2: [0x3c], F3: [0x3d], F4: [0x3e],
  F5: [0x3f], F6: [0x40], F7: [0x41], F8: [0x42], F9: [0x43], F10: [0x44], F11: [0x57], F12: [0x58],
  NumpadEnter: [0xe0, 0x1c], ControlRight: [0xe0, 0x1d], AltRight: [0xe0, 0x38], Home: [0xe0, 0x47],
  ArrowUp: [0xe0, 0x48], PageUp: [0xe0, 0x49], ArrowLeft: [0xe0, 0x4b], ArrowRight: [0xe0, 0x4d],
  End: [0xe0, 0x4f], ArrowDown: [0xe0, 0x50], PageDown: [0xe0, 0x51], Insert: [0xe0, 0x52],
  Delete: [0xe0, 0x53],
  // ⌘ is a Ctrl, for a Mac, where Ctrl and an arrow switch desktops.
  MetaLeft: [0x1d], MetaRight: [0xe0, 0x1d],
};

const MOUSE_MS = 30;
const MOUSE = 0xf0;

/// KeyboardEvent.code to a watch's buttons, as Pebble OS's emulator has
/// the arrows; and Enter and Escape, for what they mean everywhere else.
const WATCH_KEYS = {
  ArrowLeft: "back", ArrowUp: "up", ArrowRight: "select", ArrowDown: "down",
  Escape: "back", Backspace: "back", Enter: "select",
};
/// How bright a watch's picture is with its backlight off, of 255.
const BACKLIGHT_OFF = 180;
/// What the watch's phone is asked for with a button: more, and in other
/// words, is typed at the door (`help`).
const PHONE = [
  ["Notify", "notify Ada: The kettle is on"],
  ["Say", "say On my way"],
  ["Call", "call Ada Lovelace, 555 0199"],
  ["End call", "call end"],
  ["Music", "music on"],
  ["Pause", "music pause"],
  ["Next", "music next"],
  ["Weather", "weather Paris: 18 rain 21 12 sun 25 14"],
  ["Event", "event 15 30 Tea @ the kitchen"],
];
/// How often a finger's moving is sent, at most.
const TOUCH_MS = 16;

const hex = (bytes) => bytes.map((b) => b.toString(16).padStart(2, "0")).join("");

/// The door's `zone` line for the time zone here.
export function zoneLine() {
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone ?? "";
  return `zone ${-new Date().getTimezoneOffset()} ${/^[\w+\/-]+$/.test(zone) ? zone : ""}`.trim();
}

export class ScreenView {
  /// `body` is the panel's body; `read` reads a store path at the instant
  /// in view; `type` sends a line to the board's front door; `live` says
  /// whether the page is following the live run, whose frames are sent.
  /// `ask(x, y)`, if given, is asked where a pixel came from: an
  /// Alt-click on the screen. `install(file)` puts an app on a watch, and
  /// resolves to what came of it, and `phone(line)` asks its phone for
  /// something, the same. `worn()` is called once the board turns
  /// out to be a watch.
  constructor(body, { read, type, live = () => false, ask = null, zone = true, install = null, phone = null, talk = null, worn = () => {} }) {
    this.phone = phone;
    this.talk = talk;
    this.install = install;
    this.worn = worn;
    this.zone = zone;
    this.read = read;
    this.ask = ask;
    this.type = type;
    this.live = live;
    this.pushedAt = 0;
    this.frame = null; // the count of the frame drawn
    this.busy = false;
    this.held = new Set();
    this.shown = 0; // frames drawn, and since when, for the rate
    this.since = performance.now();
    body.innerHTML = `<div class="screen-frame"><canvas class="screen-canvas" tabindex="0" title="click, then play: the mouse turns, walks and fires (right button strafes); arrows move, Ctrl or ⌘ fires, Space opens, Alt strafes, Shift runs; Esc lets the mouse go, and again for the menu. Alt-click a pixel to ask where it came from"></canvas></div>
      <div class="dim screen-status">no frame yet</div>`;
    this.watch = false; // whether the board is a watch: its frames say
    this.buzzes = 0; // how many times it has buzzed, as of the frame drawn
    this.finger = null; // where a finger is on a watch's screen, if one is
    this.fingerAt = 0;
    this.canvas = body.querySelector("canvas");
    this.status = body.querySelector(".screen-status");
    this.context = this.canvas.getContext("2d");
    this.canvas.addEventListener("keydown", (event) => this.key(event, true));
    this.canvas.addEventListener("keyup", (event) => this.key(event, false));
    // Keys still down when the screen loses the focus are let go, or the
    // board would hold them down for ever.
    this.canvas.addEventListener("blur", () => {
      for (const code of this.held) this.send(code, false);
      this.held.clear();
    });
    // A watch's screen is touched, not clicked: see `touch`.
    this.canvas.addEventListener("pointermove", (event) => this.finger && this.touch(event, false));
    for (const lifted of ["pointerup", "pointercancel"]) {
      this.canvas.addEventListener(lifted, () => {
        if (!this.finger) return;
        this.finger = null;
        this.type("touch up");
      });
    }
    this.canvas.addEventListener("pointerdown", (event) => {
      // Alt-click, the pointer free: where that pixel came from, not a game.
      if (event.altKey && this.ask && document.pointerLockElement !== this.canvas) {
        event.preventDefault();
        const box = this.canvas.getBoundingClientRect();
        const x = Math.floor(((event.clientX - box.left) / box.width) * this.canvas.width);
        const y = Math.floor(((event.clientY - box.top) / box.height) * this.canvas.height);
        return this.ask(x, y);
      }
      this.canvas.focus();
      if (this.watch) {
        this.canvas.setPointerCapture?.(event.pointerId);
        return this.touch(event, true);
      }
      if (document.pointerLockElement !== this.canvas) this.canvas.requestPointerLock?.();
    });
    this.buttons = 0; // held, as the packet's low bits have them
    this.sentButtons = 0;
    this.moved = [0, 0]; // across and up, not yet sent
    // Browser buttons 0, 1, 2 are left, middle, right; the packet's bits
    // are left, right, middle.
    const bit = (button) => [1, 4, 2][button] ?? 0;
    this.canvas.addEventListener("mousemove", (event) => {
      if (document.pointerLockElement !== this.canvas) return;
      this.moved[0] += event.movementX;
      this.moved[1] -= event.movementY;
    });
    this.canvas.addEventListener("mousedown", (event) => {
      if (document.pointerLockElement !== this.canvas) return;
      event.preventDefault();
      this.buttons |= bit(event.button);
    });
    this.canvas.addEventListener("mouseup", (event) => {
      if (document.pointerLockElement !== this.canvas) return;
      this.buttons &= ~bit(event.button);
    });
    this.canvas.addEventListener("contextmenu", (event) => event.preventDefault());
    // The pointer let go (Esc, another window): its buttons are let go too.
    document.addEventListener("pointerlockchange", () => {
      if (document.pointerLockElement === this.canvas) return;
      this.buttons = 0;
      this.moved = [0, 0];
    });
    setInterval(() => this.sendMouse(), MOUSE_MS);
    const tick = () => {
      this.poll();
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }

  /// The board is a watch: its shape, its buttons beside its screen, and
  /// what the panel says of itself.
  becomeWatch(round, hears) {
    this.watch = true;
    // A watch is told its time zone by its phone, and the bench is this
    // one's: the zone here, by its offset and — for its daylight saving,
    // which the firmware knows by name — its name. Not by a page that has
    // only joined a run: whoever began it has told it.
    if (this.zone) this.type(zoneLine());
    const frame = this.canvas.parentElement;
    frame.classList.add("watch");
    this.canvas.classList.toggle("round", round);
    this.canvas.title = "a watch: the arrow keys are its buttons — left is back, right is select — and the pointer a finger on its screen: tap a row to open it, drag to scroll, swipe right to go back. Its picture dims as its backlight goes out. Alt-click a pixel to ask where it came from";
    const button = (name) => `<button type="button" class="watch-button" data-button="${name}" title="${name}">${name}</button>`;
    frame.insertAdjacentHTML("afterbegin", `<div class="watch-side">${button("back")}</div>`);
    frame.insertAdjacentHTML("beforeend", `<div class="watch-side">${button("up")}${button("select")}${button("down")}</div>`);
    for (const element of frame.querySelectorAll(".watch-button")) {
      const name = element.dataset.button;
      let held = false;
      const set = (down) => {
        if (held === down) return;
        held = down;
        element.classList.toggle("held", down);
        this.type(`button ${name} ${down ? "down" : "up"}`);
      };
      element.addEventListener("pointerdown", (event) => {
        element.setPointerCapture?.(event.pointerId);
        set(true);
      });
      for (const lifted of ["pointerup", "pointercancel", "blur"]) element.addEventListener(lifted, () => set(false));
    }
    if (this.install) {
      frame.insertAdjacentHTML("afterend", `<div class="watch-apps"><button type="button">Install app…</button><input type="file" accept=".pbw" multiple hidden>
        <span class="watch-said" role="status">a .pbw, or drop one on the watch</span></div>`);
      const row = frame.nextElementSibling;
      if (this.phone) {
        row.insertAdjacentHTML("afterend", `<div class="watch-phone" role="group" aria-label="the watch's phone"><span class="dim">phone:</span>
          ${PHONE.map(([name], n) => `<button type="button" data-n="${n}">${name}</button>`).join("")}</div>`);
        const buttons = row.nextElementSibling;
        buttons.onclick = async (event) => {
          const entry = PHONE[event.target.dataset?.n];
          if (!entry) return;
          this.say("asking the phone…", "busy");
          const { ok, text } = await this.phone(entry[1]);
          this.say(text, ok ? "ok" : "failed");
        };
        if (this.talk && hears) this.talks(buttons);
      }
      const [button, input] = [row.querySelector("button"), row.querySelector("input")];
      this.said = row.querySelector(".watch-said");
      button.onclick = () => input.click();
      input.onchange = () => {
        for (const file of input.files) this.installApp(file);
        input.value = ""; // so that the same file, built again, is a change
      };
    }
    const heading = this.canvas.closest(".panel")?.querySelector("h2");
    if (heading) heading.innerHTML = `<span class="path">screen</span> — the watch's; click it and use the arrow keys, or touch it`;
    this.worn();
  }

  /// The button held to talk to the watch, and the one that plays what the
  /// phone heard of it.
  talks(row) {
    row.insertAdjacentHTML("beforeend", `<button type="button" class="watch-talk" title="hold it, and talk: the watch hears your microphone while it listens — to a reply by voice, say">Hold to talk</button>
      <button type="button" class="watch-heard" hidden>Play what it heard</button>
      <button type="button" class="watch-words" hidden title="fetches a small speech model, once, and runs it in this page: your voice stays on this computer">Understand speech (47 MB)</button>`);
    const words = row.querySelector(".watch-words");
    this.talk.understands().then((does) => (words.hidden = does), () => {});
    words.onclick = async () => {
      words.disabled = true;
      try {
        await this.talk.learn((part) => this.say(`fetching the speech model: ${Math.floor(100 * part)}%`, "busy"));
        words.hidden = true;
        this.say("what you say to the watch is now made out, in this page", "ok");
      } catch (error) {
        this.say(`the speech model: ${error.message ?? error}`, "failed");
      }
      words.disabled = false;
    };
    const button = row.querySelector(".watch-talk");
    let held = false;
    const set = async (down) => {
      if (held === down) return;
      held = down;
      button.classList.toggle("held", down);
      try {
        if (!down) {
          if (await this.talk.stop()) return this.say("", "ok");
          return this.say("nothing was heard: hold it until it says to talk", "failed");
        }
        this.say("opening the microphone…", "busy");
        await this.talk.start();
        if (held) this.say("talk: the watch hears you, when it listens", "busy");
      } catch (error) {
        this.say(`the microphone: ${error.message ?? error}`, "failed");
      }
    };
    button.addEventListener("pointerdown", (event) => {
      button.setPointerCapture?.(event.pointerId);
      set(true);
    });
    for (const lifted of ["pointerup", "pointercancel", "blur"]) button.addEventListener(lifted, () => set(false));
    for (const [type, down] of [["keydown", true], ["keyup", false]]) {
      button.addEventListener(type, (event) => event.code === "Space" && (event.preventDefault(), set(down)));
    }
  }

  /// What the phone heard of a dictation, to be played: `play()` does.
  heard(play) {
    const button = this.canvas.closest(".panel, body").querySelector(".watch-heard");
    if (!button) return;
    button.hidden = false;
    button.onclick = play;
  }

  /// Says something of an app beside the watch: `state` is `busy`, `ok` or
  /// `failed`.
  say(text, state) {
    this.said.textContent = text;
    this.said.dataset.state = state;
  }

  /// Puts an app on the watch, saying beside it how that goes.
  async installApp(file) {
    const say = (text, state) => this.say(text, state);
    say(`installing ${file.name}…`, "busy");
    try {
      const { ok, text } = await this.install(file);
      say(text, ok ? "ok" : "failed");
      return ok;
    } catch (error) {
      say(`${file.name} could not be read: ${error.message ?? error}`, "failed");
      return false;
    }
  }

  /// A finger on a watch's screen, down or moved: the pixel under it.
  touch(event, down) {
    const now = performance.now();
    if (!down && now - this.fingerAt < TOUCH_MS) return;
    const box = this.canvas.getBoundingClientRect();
    const at = (offset, size, pixels) => Math.max(0, Math.min(pixels - 1, Math.floor((offset / size) * pixels)));
    const x = at(event.clientX - box.left, box.width, this.canvas.width);
    const y = at(event.clientY - box.top, box.height, this.canvas.height);
    if (!down && this.finger[0] === x && this.finger[1] === y) return;
    this.finger = [x, y];
    this.fingerAt = now;
    this.type(`touch ${x} ${y}`);
  }

  key(event, down) {
    const code = (this.watch ? WATCH_KEYS : SCAN_CODES)[event.code];
    if (!code) return;
    event.preventDefault();
    event.stopPropagation();
    // The board knows a key is held: a repeat is nothing new.
    if (event.repeat) return;
    if (down) this.held.add(event.code);
    else this.held.delete(event.code);
    this.send(event.code, down);
  }

  send(name, down) {
    if (this.watch) return this.type(`button ${WATCH_KEYS[name]} ${down ? "down" : "up"}`);
    const code = SCAN_CODES[name];
    const bytes = down ? code : [...code.slice(0, -1), code.at(-1) | 0x80];
    this.type(`keys ${hex(bytes)}`);
  }

  /// A mouse packet, when the mouse has moved or a button changed: at most
  /// a signed byte of movement each way, the rest kept for the next.
  sendMouse() {
    if (this.watch) return;
    const [x, y] = this.moved;
    if (!x && !y && this.buttons === this.sentButtons) return;
    const clamp = (n) => Math.max(-127, Math.min(127, Math.trunc(n)));
    const [dx, dy] = [clamp(x), clamp(y)];
    this.moved = [x - dx, y - dy];
    this.sentButtons = this.buttons;
    this.type(`keys ${hex([MOUSE | this.buttons, dx & 0xff, dy & 0xff])}`);
  }

  /// A frame the worker sent: drawn if the page is following the live run
  /// and it is newer than the one drawn.
  pushed(value) {
    if (!this.live()) return;
    this.pushedAt = performance.now();
    if (value.frame > (this.frame ?? -1)) this.draw(value);
  }

  /// Asks for a newer frame than the one drawn, one ask at a time: when the
  /// page stands at an instant, or no frame has been sent lately.
  async poll() {
    if (this.busy || (this.live() && performance.now() - this.pushedAt < 250)) return;
    this.busy = true;
    try {
      const answer = await this.read(`board/display/${this.frame ?? 0}`);
      // Live, it is read at the instant the panels were last brought up to,
      // which is behind the frames sent: one older than what is drawn is
      // the past.
      if (this.live() && answer?.frame < this.frame) return;
      if (answer?.off) this.status.textContent = "the panel is dark";
      else if (answer?.pixels !== undefined) this.draw(answer);
    } catch {
      // No board, or none at this instant: nothing to draw.
    } finally {
      this.busy = false;
    }
  }

  draw({ frame, width, height, format, palette, pixels, watch = false, round = false, hears = false, buzzes = 0, light = 100 }) {
    if (watch && !this.watch) this.becomeWatch(round, hears);
    // The motor has run since the last frame: the watch is seen to buzz.
    if (buzzes > this.buzzes) {
      this.canvas.classList.remove("buzz");
      void this.canvas.offsetWidth;
      this.canvas.classList.add("buzz");
    }
    this.buzzes = buzzes;
    if (this.canvas.width !== width || this.canvas.height !== height) {
      this.canvas.width = width;
      this.canvas.height = height;
      this.image = this.context.createImageData(width, height);
    }
    const bytes = Uint8Array.from(atob(pixels), (c) => c.charCodeAt(0));
    const out = this.image.data;
    if (format === "indexed") {
      const colours = Uint8Array.from(atob(palette), (c) => c.charCodeAt(0));
      for (let i = 0, o = 0; i < bytes.length; i++, o += 4) {
        const c = 3 * bytes[i];
        out[o] = colours[c];
        out[o + 1] = colours[c + 1];
        out[o + 2] = colours[c + 2];
        out[o + 3] = 255;
      }
    } else {
      for (let i = 0, o = 0; i < bytes.length; i += 3, o += 4) {
        out[o] = bytes[i];
        out[o + 1] = bytes[i + 1];
        out[o + 2] = bytes[i + 2];
        out[o + 3] = 255;
      }
    }
    // A watch's backlight: off, its picture is as dim as Pebble OS's own
    // emulator shows it, 180 parts in 255, and on, as bright as it is drawn.
    if (watch && light < 100) {
      const level = (BACKLIGHT_OFF + ((255 - BACKLIGHT_OFF) * light) / 100) / 255;
      for (let o = 0; o < out.length; o += 4) {
        out[o] *= level;
        out[o + 1] *= level;
        out[o + 2] *= level;
      }
    }
    this.context.putImageData(this.image, 0, 0);
    // A board without a panel never gets this far, and its page never
    // shows the screen.
    this.canvas.closest(".panel").hidden = false;
    this.frame = frame;
    this.shown++;
    const now = performance.now();
    if (now - this.since >= 1000) {
      const rate = (1000 * this.shown) / (now - this.since);
      this.status.textContent = `frame ${frame} · ${rate.toFixed(1)} a second here · ${width}×${height}`;
      this.shown = 0;
      this.since = now;
    }
  }
}
