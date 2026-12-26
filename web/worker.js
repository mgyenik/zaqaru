// The page's Worker: a session (`session.js`) whose first client is the
// page, by message. `{ type: "bridge", url, name, demo }` offers the same
// session to the debug server at `url` as well, so that a tool on the desk
// reads and drives the run this browser holds (see `bridge` in `remote.js`).

import { attach, handle } from "./session.js";

const page = attach((message) => postMessage(message));
let bridged = false;

onmessage = async ({ data: message }) => {
  if (message.type !== "bridge") return handle(page, message);
  if (bridged) return;
  bridged = true;
  const [{ bridge }, store] = await Promise.all([import("./remote.js"), import("./store.js")]);
  bridge(message, store, (state) => postMessage({ type: "bridged", ...state }));
};
