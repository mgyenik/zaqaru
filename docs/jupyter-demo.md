# Browser-local OCI demos

Run `bash web/serve.sh` and open the full URL it prints. The launcher builds and
validates Django and Jupyter, then serves a selector at `/web/?demo=django`.
Docker and Node are needed for the first build; cached launches need Python 3.
A busy port falls back to an available loopback port.

Select **Jupyter Notebook** to open `Welcome.ipynb`, choose **Python 3 (ipykernel)**
if a kernel dialog appears, and run cells with **Shift+Enter**. The build prepares
the notebook session and Python kernel before taking its snapshot, so opening
the demo attaches to that ready kernel. Loading the frontend and reconnecting
can still take several minutes with debugger recording enabled; the application
pane shows its startup phase and elapsed time. The image contains ordinary
Notebook 7, Jupyter Server, CPython, ipykernel and ZeroMQ packages, with exact
package versions in `demo/jupyter/requirements.txt`. All these programs execute
as amd64 guest code inside Zaqaru Wasm. Docker is only a build tool. Both Jupyter's internal ZeroMQ channels and its
HTTP/WebSocket endpoint use virtual TCP. Route-netlink supports read-only
discovery of the guest's IPv4 loopback interface; it cannot change host routes
or expose host network interfaces.

## Virtual iframe

The HTTP server serves the debugger, bridge scripts, Wasm and snapshot artifacts.
It does not run Python or proxy application requests. The notebook UI's HTML,
JavaScript, styles, APIs, files and kernel channels come from the guest itself:

```text
Notebook iframe
  HTTP fetch/navigation → service worker → MessagePort
  WebSocket API         → injected adapter → MessagePort
                                              ↓
                                   browser Worker / Edge
                                              ↓
                                 Zaqaru virtual TCP sockets
                                              ↓
                                   Jupyter → Python kernel
```

The service worker intercepts `/web/virtual/` and returns an error if the owning
session is absent. It never falls back to a network fetch. Each debugger tab owns
its Worker and session; service-worker restarts reconnect to that owner. A
streaming Edge interface carries HTTP framing and real WebSocket upgrade/frame
bytes, including binary messages, fragments and ping/pong.

Native WebSockets bypass service workers according to the
[WebSocket standard](https://websockets.spec.whatwg.org/#opening-handshake).
An adapter is therefore injected before Jupyter's scripts and implements the
WebSocket API through a MessagePort, without constructing a native socket.
This supports Jupyter's [kernel channel protocol](https://jupyter-server.readthedocs.io/en/latest/developers/websocket-protocols.html).
The bridge adds a fixed, public demo token inside the virtual connection.

## State and limits

The debugger panes read live state from the same instance as the notebook.
Switching demos or resetting terminates that instance and restores a fresh
snapshot. Notebook saves go into the guest's in-memory filesystem; download a
notebook to retain it across resets or page closure. IPython's SQLite history is
configured with `hist_file=':memory:'`, and notebook trust signatures use
`NotebookNotary.db_file=':memory:'`; filesystem record locks remain unsupported.
Trust checks still apply, with their database scoped to this instance. The application iframe shares the debugger worker’s live container and sits in
the pane matrix alongside processes, files, sockets, and console. Pause stops
guest execution. Historical seeks inspect a replay container; the iframe stays
at the live frontier and is disabled until playback resumes. Browser DOM and
JavaScript state are not rewound. Historical replay cannot write to the live
iframe’s sockets. During playback, panes refresh once per second, execution
reports progress roughly every 100 ms, and demo checkpoints default to ten billion
instructions (`&every=...` overrides this). Switching demos or resetting reloads
the snapshot.

This is a trusted, bundled demo, with a same-origin iframe. It is not an origin
isolation boundary for arbitrary hostile notebook output. Terminals and language
server extensions are disabled. HTTP responses and WebSocket messages are capped
at 64 MiB. The current route/configuration assumes deployment at `/web/` on
localhost (or HTTPS); loading the files directly with `file://` is unsupported.
External network services are not available to the guest.

## Build and validation

```sh
bash web/demo.sh --demo all
bash web/demo.sh --demo jupyter
bash web/serve.sh 8080
node --test web/test-virtual-network.mjs
python3 web/test-demo-build.py
python3 web/test-serve.py
node web/check-jupyter.mjs web/demo/jupyter/jupyter.wasm web/demo/jupyter/jupyter.snapshot
node web/test-demos.mjs django
node web/test-demos.mjs jupyter
```

Each demo has a separate content-hashed cache, written only after validation.
Boot, notebook/kernel warm-up, gzip compression and validation are all part of
the build. Warm-up loads the frontend APIs and executes a cell without recording
history. The Jupyter check loads the included notebook, attaches to the restored
Python kernel, completes its kernel-info handshake and executes `1 + 1` over its virtual WebSocket,
requires result `2`, a successful reply and idle status, saves/reads a file, and
shuts down the session. The Chrome test uses the actual notebook frontend and
disables its physical static server before running arithmetic, stdout and file I/O cells; virtual application
requests reaching that server fail the test.
Chrome may attempt a background service-worker script update; the test returns
503 for that request too, and notebook execution must continue without it.

Compatibility fixes include a continuous process-wide timestamp counter across
thread switches, matching deadline expiration to the guest's calibrated clock,
and preserving elapsed host time during idle periods. These prevent clock jumps
and long Python thread stalls. Other fixes respect the destination width of accelerated
`LEA` instructions (which fixes zlib decompression), loopback discovery via route-netlink and rotating ephemeral port allocation (Jupyter reserves
multiple ports by binding port zero and closing each socket), correct interpreter
`argv[0]` for shebang scripts (so Python launches its interpreter as a subprocess), session/process
group tracking and signals, and normal-priority thread scheduling calls.
Real-time scheduling and `setpgid` remain unsupported. Normal scheduling follows
[Linux's SCHED_OTHER priority-zero contract](https://man7.org/linux/man-pages/man2/sched_setscheduler.2.html).

Local validation on Apple Silicon passed 246 kernel tests, 82 CPU unit/bytecode
tests, nine virtual-network tests, four Python cache/launcher tests, both
snapshot validators and the Chrome offline notebook/switch/reset test. The
hardware ptrace comparison suite failed with `PTRACE_GETREGS: Input/output error`
under amd64 Docker emulation; it is not included in those passing counts.
Notebook 7.6.2 also emits a shortcut-settings `schema` TypeError during frontend
initialization. It does not prevent the tested cell execution, file I/O or demo
switching, but settings customization is not covered by this validation.

Directory lookups through an existing cwd or directory descriptor follow its
writable-layer copy, so a notebook can reopen a relative file it just created.
The regression test reproduces `ENOENT` before the fix.
