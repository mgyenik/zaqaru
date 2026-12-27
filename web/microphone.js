// A microphone, granted to a container as a store: what is said to the page
// is heard by the watch on the bench.
//
// The kernel reads it at `services/microphone` (`paths::MICROPHONE`), as it
// reads any store, and only while the board's own microphone is on:
// `pending/{max}` is at most so many bytes of samples — 16 bits, the low byte
// first, 16,000 a second — or absent while there are none. Each answer is on
// the recording, so a run gone back over hears again what it heard.
//
// Asking for a microphone, and hearing it, is the page's (`Talk`); holding
// what was heard until it is read is the worker's, where the container runs
// (`Microphone`). A watch slower than the clock is behind, and misses nothing.

const RATE = 16000;
/// How much is in hand before any is given, in samples: sound comes from the
/// page in pieces, unevenly, and a watch that was held up catches up faster
/// than anyone talks: what it finds missing then it hears as silence, in the
/// middle of a word. Dictation does not mind being this much late.
const AHEAD = 0.6 * RATE;
/// How much is kept for a watch that is not listening yet, or is slow.
const KEPT = 60 * RATE;
/// The loudest sample there is: the firmware makes them three times as loud,
/// and clips what is then too loud.
const LOUDEST = 32767 / 3;

export class Microphone {
  constructor() {
    this.clear();
  }

  clear() {
    this.pieces = []; // Int16Array each
    this.length = 0;
    this.over = false; // no more is coming
    this.flowing = false;
  }

  /// Someone begins to talk: what was left of before is not heard.
  begin() {
    this.clear();
  }

  /// Takes samples, as bytes: they may have come from a page elsewhere.
  hear(bytes) {
    const samples = new Int16Array(bytes.slice().buffer);
    this.pieces.push(samples);
    this.length += samples.length;
    while (this.length > KEPT) this.length -= this.pieces.shift().length;
  }

  end() {
    this.over = true;
  }

  read(path) {
    const [what, most] = path.slice(-2).map((segment) => new TextDecoder().decode(segment));
    if (what !== "pending") return null;
    if (this.length === 0) this.flowing = false;
    else if (this.over || this.length >= AHEAD) this.flowing = true;
    if (!this.flowing) return null;
    const out = new Int16Array(Math.min(this.length, Number(most) >> 1));
    for (let at = 0; at < out.length; ) {
      const piece = this.pieces[0];
      const part = piece.subarray(0, out.length - at);
      out.set(part, at);
      at += part.length;
      if (part.length === piece.length) this.pieces.shift();
      else this.pieces[0] = piece.subarray(part.length);
    }
    this.length -= out.length;
    return new Uint8Array(out.buffer);
  }

  write() {
    throw "a microphone is not written to";
  }

  /// A copy, for a checkpoint: it is answered from the recording.
  snapshot() {
    return new Microphone();
  }
}

/// Runs beside the page's audio: hands on what the microphone hears.
const TAP = `registerProcessor("tap", class extends AudioWorkletProcessor {
  constructor() { super(); this.held = new Int16Array(800); this.at = 0; }
  process([[channel]]) {
    for (const sample of channel ?? []) {
      this.held[this.at++] = Math.max(-1, Math.min(1, sample)) * ${LOUDEST};
      if (this.at === this.held.length) { this.port.postMessage(this.held.slice()); this.at = 0; }
    }
    return true;
  }
});`;

/// The page's half: hears its user while they talk. `tell(message)` tells the
/// worker, `{ begin }`, `{ samples }` or `{ end }`.
export class Talk {
  constructor(tell) {
    this.tell = tell;
    this.heard = false; // anything, since it began
    this.hearing = null; // a promise of { context, stream, node }
  }

  /// Begins, asking for the microphone if need be: throws if it is refused.
  async start() {
    if (this.hearing) return;
    if (!navigator.mediaDevices) throw Error("a browser gives a page its microphone only at https: or on localhost");
    this.heard = false;
    this.tell({ begin: true });
    this.hearing = this.open();
    this.hearing.catch(() => (this.hearing = null));
    await this.hearing;
  }

  async open() {
    // Ready before the microphone is open, or the first word is missed.
    const context = new AudioContext({ sampleRate: RATE });
    const module = URL.createObjectURL(new Blob([TAP], { type: "text/javascript" }));
    try {
      await context.audioWorklet.addModule(module);
    } finally {
      URL.revokeObjectURL(module);
    }
    await context.resume();
    let stream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: false } });
    } catch (error) {
      await context.close();
      throw error;
    }
    const node = new AudioWorkletNode(context, "tap", { numberOfOutputs: 0 });
    node.port.onmessage = ({ data }) => {
      this.heard = true;
      this.tell({ samples: new Uint8Array(data.buffer) });
    };
    context.createMediaStreamSource(stream).connect(node);
    return { context, stream, node };
  }

  /// Ends, and lets the microphone go: false if it was not open in time to
  /// hear anything.
  async stop() {
    const hearing = await this.hearing?.catch(() => null);
    this.hearing = null;
    if (!hearing) return true; // it was refused, which `start` has said
    for (const track of hearing.stream.getTracks()) track.stop();
    await hearing.context.close();
    this.tell({ end: true });
    return this.heard;
  }
}
