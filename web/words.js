// Makes out the words of a dictation: a speech model run here, in a worker of
// the page's, so that nobody's voice leaves the browser. It is given what the
// watch's phone heard, not what the page's microphone did, so that the words
// are only as good as the watch's sound.
//
// The model is Moonshine tiny, English (Useful Sensors, MIT), as its ONNX
// community publishes it, and what runs it is ONNX Runtime (Microsoft, MIT).
// Neither is in this repository: they are fetched when the page's user asks
// (47 MB), each file only as the one it was when this was written, by its
// SHA-256, and kept in the browser's cache.
//
// Messages in:  { type: "load", fetch }     from the cache, or, with `fetch`, from the web
//               { type: "words", id, sound }   samples from -1 to 1, 16,000 a second
// Messages out: { type: "progress", done, of }  { type: "ready", ready }
//               { type: "words", id, words | error }

const RUNTIME = "https://cdn.jsdelivr.net/npm/onnxruntime-web@1.31.1/dist/";
const MODEL = "https://huggingface.co/onnx-community/moonshine-tiny-ONNX/resolve/a6da1241cd305dcd64eab1edbd615f2bb9aabb95/";
export const FILES = {
  runtime: [`${RUNTIME}ort.wasm.min.mjs`, 53725, "c21d9c326d453a4a61398270c804d5979e118540597cb0c07f7b3d64e6098234"],
  glue: [`${RUNTIME}ort-wasm-simd-threaded.mjs`, 24738, "30ed0b5cd1182ede931fea448afb567d4dc705ec957af09f108a2be5f770dac3"],
  wasm: [`${RUNTIME}ort-wasm-simd-threaded.wasm`, 14848852, "4b884c203b0fa48d057be3332c65513ff85aa3c5bddd6946acc0fab7ecda001d"],
  encoder: [`${MODEL}onnx/encoder_model_quantized.onnx`, 7937661, "c6fc4b7bc5af75c0591fd157a1f3829b533d18e9769a888fd95a62e470dd4f4a"],
  decoder: [`${MODEL}onnx/decoder_model_merged_quantized.onnx`, 20243286, "eed87831c3a6103534aae7d47a5d485025c659a1323901513961c39fe8a1a367"],
  tokenizer: [`${MODEL}tokenizer.json`, 3761754, "7b913404bdd039af4756783218af4440bc07fb7d6d8258d677e34f95b3ec416f"],
};
const CACHE = "zaqaru-words-1";
const [BEGIN, END] = [1, 2]; // the tokens a text starts and stops with
const LAYERS = 6;
/// The most it says for a second of sound: past that it is repeating itself.
const TOKENS_A_SECOND = 6.5;

/// The files' bytes, by name; null if they are not all in the cache and are
/// not to be fetched.
async function files(fetching, progress) {
  const cache = await caches.open(CACHE);
  const of = Object.values(FILES).reduce((sum, [, size]) => sum + size, 0);
  let done = 0;
  const out = {};
  for (const [name, [url, , wanted]] of Object.entries(FILES)) {
    let response = await cache.match(url);
    if (!response && !fetching) return null;
    const kept = !!response;
    response ??= await fetch(url, { credentials: "omit", referrerPolicy: "no-referrer" });
    if (!response.ok) throw Error(`${url}: ${response.status}`);
    const pieces = [];
    for (const reader = response.body.getReader(); ; ) {
      const { value, done: over } = await reader.read();
      if (over) break;
      pieces.push(value);
      progress((done += value.length), of);
    }
    const bytes = new Uint8Array(await new Blob(pieces).arrayBuffer());
    const digest = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)), (byte) => byte.toString(16).padStart(2, "0")).join("");
    if (digest !== wanted) {
      await cache.delete(url);
      throw Error(`${url} is not the file it was`);
    }
    if (!kept) await cache.put(url, new Response(bytes));
    out[name] = bytes;
  }
  return out;
}

/// A recognizer, of ONNX Runtime and the files' bytes: `await it(sound)` is
/// the words.
export async function recognizer(ort, { encoder, decoder, tokenizer }) {
  ort.env.wasm.numThreads = 1; // more need the page isolated from others
  const [encode, decode] = [await ort.InferenceSession.create(encoder), await ort.InferenceSession.create(decoder)];
  const pieces = [];
  for (const [piece, id] of Object.entries(JSON.parse(new TextDecoder().decode(tokenizer)).model.vocab)) pieces[id] = piece;
  return async (all) => {
    const sound = spoken(all);
    if (sound.length < 1600) return "";
    const { last_hidden_state: heard } = await encode.run({ input_values: new ort.Tensor("float32", sound, [1, sound.length]) });
    const past = {};
    for (let layer = 0; layer < LAYERS; layer++) {
      for (const part of ["decoder.key", "decoder.value", "encoder.key", "encoder.value"]) past[`past_key_values.${layer}.${part}`] = new ort.Tensor("float32", new Float32Array(0), [1, 8, 0, 36]);
    }
    const said = [];
    let last = BEGIN;
    for (let most = Math.ceil((sound.length / 16000) * TOKENS_A_SECOND); most > 0; most--) {
      const out = await decode.run({
        input_ids: new ort.Tensor("int64", BigInt64Array.of(BigInt(last)), [1, 1]),
        encoder_hidden_states: heard,
        use_cache_branch: new ort.Tensor("bool", Uint8Array.of(said.length ? 1 : 0), [1]),
        ...past,
      });
      const scores = out.logits.data;
      last = 0;
      for (let id = 1; id < scores.length; id++) if (scores[id] > scores[last]) last = id;
      if (last === END) break;
      said.push(last);
      // What it made of the sound it makes once, the first time.
      for (const name of Object.keys(past)) if (said.length === 1 || name.includes(".decoder.")) past[name] = out[name.replace("past_key_values", "present")];
    }
    return textOf(said.map((id) => pieces[id] ?? ""));
  };
}

/// The part of a sound somebody speaks in, with a little either side: given
/// seconds of silence as well, the model may make out nothing.
export function spoken(sound) {
  const FRAME = 320;
  const loud = [];
  for (let at = 0; at + FRAME <= sound.length; at += FRAME) {
    let sum = 0;
    for (let i = at; i < at + FRAME; i++) sum += sound[i] * sound[i];
    loud.push(Math.sqrt(sum / FRAME));
  }
  const enough = loud.reduce((most, x) => Math.max(most, x), 0) / 25;
  const heard = (x) => x > enough;
  const [first, last] = [loud.findIndex(heard), loud.findLastIndex(heard)];
  if (first < 0) return sound.subarray(0, 0);
  return sound.subarray(Math.max(0, first - 10) * FRAME, Math.min(sound.length, (last + 11) * FRAME));
}

/// The text pieces make: `▁` is a space, and `<0xE2>` a byte of a character.
export function textOf(pieces) {
  const bytes = pieces.flatMap((piece) => {
    const byte = /^<0x([0-9A-F]{2})>$/.exec(piece);
    return byte ? [parseInt(byte[1], 16)] : [...new TextEncoder().encode(piece.replaceAll("▁", " "))];
  });
  return new TextDecoder().decode(new Uint8Array(bytes)).trim();
}

/// The page's half: a worker of this file's, begun when it is first needed.
export class Words {
  /// `progress(fraction)` is told of the fetching.
  constructor(progress) {
    this.progress = progress;
    this.loaded = null; // a promise of whether it can be asked
    this.waiting = new Map();
  }

  /// Whether the model is in this browser already.
  static async kept() {
    if (!globalThis.caches || !(await caches.has(CACHE))) return false;
    const cache = await caches.open(CACHE);
    const held = await Promise.all(Object.values(FILES).map(([url]) => cache.match(url)));
    return held.every(Boolean);
  }

  /// Has the model ready: from the browser's cache, or, if `fetching`, from
  /// the web. False if it is in neither; throws what went wrong.
  load(fetching = false) {
    if (!this.worker) {
      this.worker = new Worker(new URL(import.meta.url), { type: "module" });
      this.worker.onmessage = ({ data }) => {
        if (data.type === "progress") return this.progress(data.done / data.of);
        this.waiting.get(data.type === "ready" ? "ready" : data.id)?.(data);
      };
    }
    const load = (this.loaded ?? Promise.resolve(false)).catch(() => false).then((ready) => ready || new Promise((resolve, reject) => {
      this.waiting.set("ready", ({ ready, error }) => (error ? reject(Error(error)) : resolve(ready)));
      this.worker.postMessage({ type: "load", fetch: fetching });
    }));
    this.loaded = load;
    return load;
  }

  /// The words of a sound; null if there is no model to make them out.
  async of(id, sound) {
    if (!(await this.loaded?.catch(() => false))) return null;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, ({ words, error }) => {
        this.waiting.delete(id);
        if (error) reject(Error(error));
        else resolve(words);
      });
      this.worker.postMessage({ type: "words", id, sound });
    });
  }
}

if (typeof DedicatedWorkerGlobalScope !== "undefined" && globalThis instanceof DedicatedWorkerGlobalScope) {
  let words = null;
  const load = async (fetching) => {
    const got = await files(fetching, (done, of) => fetching && postMessage({ type: "progress", done, of }));
    if (!got) return false;
    const script = (bytes) => URL.createObjectURL(new Blob([bytes], { type: "text/javascript" }));
    const ort = await import(script(got.runtime));
    ort.env.wasm.wasmPaths = { mjs: script(got.glue) };
    ort.env.wasm.wasmBinary = got.wasm;
    words = await recognizer(ort, got);
    return true;
  };
  // One thing at a time, in order: a dictation waits for a model loading.
  let last = Promise.resolve();
  onmessage = ({ data }) => {
    last = last.then(async () => {
      if (data.type === "load") {
        try {
          postMessage({ type: "ready", ready: words !== null || (await load(data.fetch)) });
        } catch (error) {
          postMessage({ type: "ready", ready: false, error: String(error.message ?? error) });
        }
      } else {
        try {
          if (!words) throw Error("there is no speech model yet");
          postMessage({ type: "words", id: data.id, words: await words(data.sound) });
        } catch (error) {
          postMessage({ type: "words", id: data.id, error: String(error.message ?? error) });
        }
      }
    });
  };
}
