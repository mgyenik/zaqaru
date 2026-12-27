// What a watch's phone heard: the Speex its watch sent it, as sound again.
// The decoder is Xiph's own, made for WebAssembly by build.sh here; COPYING
// is its licence.

let decoder = null;

async function load() {
  const response = await fetch(new URL("./speex.wasm", import.meta.url));
  return (await WebAssembly.instantiate(await response.arrayBuffer())).instance.exports;
}

/// Decodes a session's frames, each after its length, wideband: samples from
/// -1 to 1, 16,000 a second. `exports` is the decoder, if it is at hand.
export async function decodeFrames(frames, exports) {
  const { memory, open, decode, frame, samples } = exports ?? (await (decoder ??= load()));
  open();
  const out = new Float32Array(320 * count(frames));
  let made = 0;
  for (let at = 0; at < frames.length; at += frames[at] + 1) {
    const length = frames[at];
    new Uint8Array(memory.buffer, frame(), 256).set(frames.subarray(at + 1, at + 1 + length));
    if (decode(length) !== 0) throw Error(`frame ${made / 320} is not Speex`);
    for (const sample of new Int16Array(memory.buffer, samples(), 320)) out[made++] = sample / 32768;
  }
  return out;
}

function count(frames) {
  let n = 0;
  for (let at = 0; at < frames.length; at += frames[at] + 1) n++;
  return n;
}
