// An app put on a watch from the page: chosen with the button beside it, or
// dropped on it. It goes as a file dropped on the terminal does — `upload
// NAME SIZE` and its bytes, to the bench's front door, which has the watch's
// phone install it — but on a session of its own, so what came of it can be
// said beside the watch. What else the watch's phone is asked for with a
// button there goes the same way.

/// The bytes that send `bytes` to the door as a file called `name`.
export function uploadOf(name, bytes) {
  const head = new TextEncoder().encode(`upload ${name.replace(/\s+/g, "_")} ${bytes.length}\n`);
  const message = new Uint8Array(head.length + bytes.length);
  message.set(head);
  message.set(bytes, head.length);
  return message;
}

/// What the door has answered an upload, or a line for the phone, of all its session has said since
/// it opened; null until it has: its prompt has come again.
export function answerOf(text) {
  const prompts = text.split(/(?:^|\n)\$ /);
  if (prompts.length < 3) return null;
  const last = prompts[1].trim().split("\n").at(-1);
  return { ok: /^the phone (?!could not)|^a notification, /.test(last), text: last };
}

/// Whether a file is an app, by its name.
export const isApp = (file) => /\.pbw$/i.test(file.name);

/// Installs apps, one at a time, through sessions `open`ed with the door:
/// `open()` gives a session's number, `write(id, data)` sends to it, and
/// what it says is handed to `heard`.
export class Installer {
  constructor({ open, write, close }) {
    Object.assign(this, { open, write, close });
    this.sessions = new Map();
    this.last = Promise.resolve();
  }

  /// Resolves to what came of it: `{ ok, text }`.
  install(file) {
    return this.send(async () => uploadOf(file.name, new Uint8Array(await file.arrayBuffer())));
  }

  /// The same, of a line typed at the door.
  ask(line) {
    return this.send(async () => new TextEncoder().encode(`${line}\n`));
  }

  send(made) {
    const done = this.last.then(async () => {
      const message = await made();
      const id = this.open();
      return new Promise((resolve) => {
        this.sessions.set(id, { text: "", resolve });
        this.write(id, message);
      });
    });
    this.last = done.catch(() => {});
    return done;
  }

  /// Takes what a session said; false if it is none of these.
  heard({ id, data, ended, error }) {
    const session = this.sessions.get(id);
    if (!session) return false;
    session.text += data ?? "";
    const answer = answerOf(session.text) ?? (ended ? { ok: false, text: `the bench went away${error ? `: ${error}` : ""}` } : null);
    if (answer) {
      this.sessions.delete(id);
      if (!ended) this.close(id);
      session.resolve(answer);
    }
    return true;
  }
}
