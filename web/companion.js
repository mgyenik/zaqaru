// The phone's half of a watch's apps: their JavaScript (PebbleKit JS), run
// here while the watch runs the app. The watch's phone, in the board, carries
// the messages: what it has for the script comes as `news` from the worker
// (see session.js), and what the script sends goes as lines to the bench's
// front door, so a recording has it.
//
// The script is somebody's, and is not trusted with this page: it runs in a
// sandboxed frame with an origin of its own (companion-frame.js), and so does
// the settings page it opens. Its web requests are the browser's, so a server
// must allow other sites' (CORS), which a phone would not ask of it.

const hex = (bytes) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
const unhex = (text) => Uint8Array.from(text.match(/../g) ?? [], (pair) => parseInt(pair, 16));
const text = (base64) => new TextDecoder().decode(Uint8Array.from(atob(base64), (c) => c.charCodeAt(0)));

/// What the script is told of the watch it is for.
const WATCH = { platform: "gabbro", model: "pebble_round_2", language: "en_US", firmware: { major: 4, minor: 48, patch: 4, suffix: "" } };
/// Where a settings page goes when it is done.
const CLOSE = new URL("./companion-close.html", import.meta.url).href;

/// Where a settings page is found, and how it gives its answer back: by going
/// to `pebblejs://close#ANSWER`, which only a phone's browser knows. One in
/// the address itself (`data:`, as Clay makes) is changed to go to a page of
/// ours; one on the web is told of it, as the SDK's emulator tells it.
export function settingsPage(url) {
  const inline = /^data:text\/html([^,]*),(.*)$/s.exec(url);
  if (inline) {
    const html = /;base64/i.test(inline[1]) ? text(inline[2]) : decodeURIComponent(inline[2]);
    return { html: html.replaceAll("pebblejs://close#", `${CLOSE}#`) };
  }
  const page = new URL(url);
  if (!/^https?:$/.test(page.protocol)) throw new Error(`a settings page at ${page.protocol} is not opened`);
  page.searchParams.set("return_to", `${CLOSE}?`);
  return { url: page.href };
}

export class CompanionHost {
  /// `type` sends a line to the front door. `element` is where the phone's
  /// side is shown: its settings button, and what the script logs.
  constructor({ type, element }) {
    this.type = type;
    this.element = element;
    element.innerHTML = `<div class="companion-bar"><button type="button" hidden>App settings…</button> <span class="companion-app dim"></span></div>
      <div class="companion-settings" hidden></div><pre class="companion-log" hidden></pre>`;
    this.button = element.querySelector("button");
    this.name = element.querySelector(".companion-app");
    this.settings = element.querySelector(".companion-settings");
    this.log = element.querySelector(".companion-log");
    this.button.onclick = () => this.tell({ type: "showConfiguration" });
    this.app = null;
    this.number = 0; // the last message's, of 255
    window.addEventListener("message", (event) => this.heard(event));
  }

  /// News of the phone's, in order.
  news({ news, app }) {
    for (const item of news) {
      // The script sent with news is the last started: one before is over.
      if (item.started && app?.uuid === item.started) this.start(app);
      else if (item.stopped && item.stopped === this.app?.uuid) this.stop();
      else if (item.message !== undefined) this.tell({ type: "appmessage", data: unhex(item.message) });
      else if (item.answered !== undefined) this.answered(item);
    }
  }

  start({ uuid, name, script, info }) {
    this.stop();
    try {
      info = JSON.parse(text(info));
    } catch {
      info = {};
    }
    this.app = { uuid, name, script: text(script), keys: info.appKeys ?? info.messageKeys ?? {} };
    this.waiting = []; // for the frame to be up
    this.sending = null;
    this.toSend = [];
    this.up = false;
    this.element.hidden = false;
    this.log.textContent = "";
    this.log.hidden = true;
    this.name.textContent = `${name}'s JavaScript is running on the phone`;
    this.button.hidden = !info.capabilities?.includes("configurable");
    const frame = document.createElement("iframe");
    frame.setAttribute("sandbox", "allow-scripts");
    frame.hidden = true;
    this.frame = frame;
    fetch(new URL("./companion-frame.js", import.meta.url)).then((response) => response.text()).then((source) => {
      if (this.frame !== frame) return;
      frame.srcdoc = `<!doctype html><meta charset="utf-8"><script>${source}</script>`;
      this.element.append(frame);
    });
  }

  stop() {
    this.closeSettings();
    this.frame?.remove();
    this.frame = null;
    this.app = null;
    this.button.hidden = true;
    this.name.textContent = "";
  }

  /// Hands the script something, once it is there to have it.
  tell(message) {
    if (!this.app) return;
    if (!this.up) this.waiting.push(message);
    else this.frame.contentWindow.postMessage(message, "*");
  }

  say(level, line) {
    this.log.hidden = false;
    const near = this.log.scrollHeight - this.log.scrollTop - this.log.clientHeight < 20;
    const said = document.createElement("span");
    said.className = level;
    said.textContent = `${line}\n`;
    this.log.append(said);
    while (this.log.childElementCount > 500) this.log.firstElementChild.remove();
    if (near) this.log.scrollTop = this.log.scrollHeight;
  }

  heard({ source, data }) {
    if (!data || !source) return;
    if (this.page && source === this.page.contentWindow) {
      if (data.type === "pebble-close") this.closeSettings(String(data.response));
      return;
    }
    if (source !== this.frame?.contentWindow) return;
    const { id } = data;
    if (data.type === "loaded") {
      this.up = true;
      const { uuid, script, keys } = this.app;
      this.tell({ type: "start", uuid, script, keys, watch: WATCH, items: this.stored() });
      for (const message of this.waiting.splice(0)) this.tell(message);
    } else if (data.type === "log") this.say(String(data.level), String(data.text));
    else if (data.type === "message") {
      this.toSend.push({ id, data: data.data });
      this.sendNext();
    } else if (data.type === "store") this.store(data.items);
    else if (data.type === "notify") this.type(`notify ${data.title.replace(/[\r\n:]+/g, " ").trim() || this.app.name}: ${data.body.replace(/[\r\n]+/g, " ")}`);
    else if (data.type === "open") this.openSettings(data.url);
    else if (data.type === "locate") {
      const answer = (ok, result) => this.tell({ type: "answer", id, ok, result });
      if (!navigator.geolocation) return answer(false, { code: 2, message: "this browser has no location" });
      navigator.geolocation.getCurrentPosition(
        ({ coords, timestamp }) => answer(true, { timestamp, coords: Object.fromEntries(["latitude", "longitude", "accuracy", "altitude", "altitudeAccuracy", "heading", "speed"].map((name) => [name, coords[name]])) }),
        ({ code, message }) => answer(false, { code, message }),
        data.options,
      );
    }
  }

  /// One message at a time: an app has room for little more.
  sendNext() {
    if (this.sending || !this.toSend.length) return;
    const { id, data } = this.toSend.shift();
    this.number = (this.number + 1) % 256;
    this.sending = { id, number: this.number };
    this.type(`message ${this.app.uuid} ${this.number} ${hex(data)}`);
  }

  answered({ answered, taken }) {
    if (this.sending?.number !== answered) return;
    this.tell({ type: "answer", id: this.sending.id, ok: taken, result: taken ? {} : { error: "the watch did not take it" } });
    this.sending = null;
    this.sendNext();
  }

  get shelf() {
    return `zaqaru-pebble-app-${this.app.uuid}`;
  }

  stored() {
    try {
      return JSON.parse(localStorage.getItem(this.shelf)) ?? {};
    } catch {
      return {};
    }
  }

  store(items) {
    try {
      localStorage.setItem(this.shelf, JSON.stringify(items));
    } catch (error) {
      this.say("error", `what it stores is not kept: ${error.message}`);
    }
  }

  openSettings(url) {
    this.closeSettings();
    let page;
    try {
      page = settingsPage(url);
    } catch (error) {
      return this.say("error", `its settings page cannot be opened: ${error.message}`);
    }
    const frame = document.createElement("iframe");
    // A page on the web keeps its own origin, for its own storage; never ours.
    const own = page.url && new URL(page.url).origin !== location.origin;
    frame.setAttribute("sandbox", `allow-scripts allow-forms${own ? " allow-same-origin" : ""}`);
    if (page.html !== undefined) frame.srcdoc = page.html;
    else frame.src = page.url;
    const close = document.createElement("button");
    close.type = "button";
    close.textContent = "Close settings";
    close.onclick = () => this.closeSettings("");
    this.page = frame;
    this.settings.replaceChildren(close, frame);
    this.settings.hidden = false;
  }

  /// Closes the settings page, and hands the script its answer.
  closeSettings(response) {
    if (!this.page) return;
    this.page = null;
    this.settings.replaceChildren();
    this.settings.hidden = true;
    if (response !== undefined) this.tell({ type: "webviewclosed", response });
  }
}
