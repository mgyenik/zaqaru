# web

A time-travel debugger for a container, in a browser: stand nginx, gunicorn
and Django on any instruction of a request the page itself sent.

The demo is published at <https://mgyenik.github.io/zaqaru/>, built from
source by `.github/workflows/pages.yml` on every push to `main`: the
workflow runs `web/demo.sh`, checks the snapshot answers `GET /` with
Django's page (`check-demo.mjs`), and deploys it beside the page and the
landing page in `web/pages/`. Nothing built is committed.

To build and serve the local Django/Jupyter demo selector in one command:

```sh
bash web/serve.sh
```

The server starts and prints its full URL immediately. Open it while the demo
builds: a waiting page reloads automatically once the snapshot is validated.
The page shows the current stage, elapsed time and latest boot progress; the
terminal prints a status update every ten seconds even during compression.
Snapshots use gzip for fast local builds. Choose **Django** or **Jupyter Notebook**
in the selector; Jupyter opens an included notebook with executable Python cells.
The iframe communicates with the container in a browser Worker, including its
WebSocket channels. The local HTTP server serves static assets only.
An optional port argument changes the default 8000; a busy default port selects
an available port. Always use the full URL printed in the terminal. Ctrl-C stops the server. This needs Docker running, Node and
Python 3. Rust, the Wasm linker and the Linux native build run inside the existing
amd64 Docker toolchain, including on Apple Silicon; no host Rust installation is
needed. Node boots and validates the generated Wasm locally.
The first build and snapshot compression can take several minutes. Subsequent
launches reuse the validated module and compressed snapshot without Docker or
Node execution. Local source/build inputs and generated artifacts are checked by
content hash; changed inputs, missing files or damaged artifacts trigger a rebuild.
The cache record is written only after validation succeeds. Artifacts from the
older script require one build to establish this record.

```sh
bash web/demo.sh --demo all      # build every demo, compress and validate; exit
bash web/demo.sh --demo jupyter  # build only the notebook demo
bash web/demo.sh --demo hubris   # build only the Hubris bench
bash web/serve.sh                # serve cached artifacts; build only if needed
bash web/serve.sh 8080           # choose a different port
bash web/serve.sh --rebuild      # explicitly rebuild, then serve
```

Cached serving needs only Python 3. A rebuild also needs Docker and Node.
Remote image tags and package indexes are not polled on launch; `--rebuild`
reruns the build, subject to Docker's normal layer caching.

The launcher opens `/web/demos.html`, which holds all four demos (Django, the
Jupyter notebook, the Hubris bench and Doom) and switches between them with the
page's demo picker. Each demo is a debugger page of its own, kept alive: the
one asked for loads first, and once it is ready the others start one at a time
behind it, run until they are ready, and pause. A switch then shows another
page that is already running, pausing the guest left and resuming the one shown,
so it takes no time. "reset" reloads only the demo shown.

The Hubris and Doom benches are built from Hubris at a pinned commit of the
`doom` branch of github.com/akesling/hubris (`HUBRIS_COMMIT` in
`web/demo_build.py`), cloned into `target-demo/hubris`; building them also needs
Hubris's own Rust toolchain on the host. Doom needs the shareware WAD at
`demo/doom/doom1.wad` (or named by `DOOM_WAD`), which is not in the repository;
without it the launcher leaves Doom out. The launcher checks that each bench
answers (`check.mjs`) and skips their minutes-long replay and idle checks; run
`demo/hubris/build.sh` directly for those.

A single demo's page is also at `/web/?demo=django` (or `jupyter`, `hubris`,
`doom`). The application iframe is part of the debugger pane matrix there,
sharing its live container with every inspection pane.
Use pause/play to control guest execution; historical inspection does not rewind
the iframe’s browser state. The custom module loader remains at `/web/`. To build its Django
assets and serve them separately:

    web/demo.sh                           # bakes demo/hello-django, boots it under Node, writes the snapshot
    python3 -m http.server -d . 8000
    # http://localhost:8000/web/?module=demo/hello-django.wasm&snapshot=demo/hello-django.snapshot&live=80
    # press play; send "GET / HTTP/1.0\r\n\r\n" to port 80; then drag the slider back into the request

The fixture and the tests:

    web/fixture.sh web/fixture            # a small program baked, run and recorded; a server, and its snapshot
    node web/test.mjs web/fixture/module.wasm web/fixture/tape.bin web/fixture/stdout.txt web/fixture/server.wasm
    node web/browser-test.mjs             # the page itself, in headless Chrome; drives the demo too when it exists
    node web/browser-test.mjs --browser firefox --driver firefox.geckodriver   # the same in Firefox (snap)
    # replay:    http://localhost:8000/web/?module=fixture/module.wasm&tape=fixture/tape.bin
    # live:      http://localhost:8000/web/?module=fixture/server.wasm&live=8080
    #            then press play and send "ping\n" to port 8080
    # continued: http://localhost:8000/web/?module=fixture/server.wasm&snapshot=fixture/server.snapshot&live=8080

`zaqaru.js` is the host: the two imports the module needs, a mount table, a
tape to replay from or a recording to make, an edge the page sends requests
through, and snapshot and restore. It runs under Node too, which is what
`test.mjs` uses to check it against the wasmtime host's own run.
`worker.js` owns the container and its checkpoints; `app.js` is the page.

Without a tape the container runs live against the page's clock and
entropy; everything the host answers is recorded, so the slider still seeks
into the run's past by re-executing from a checkpoint against the
recording. The edge panel sends a request to a listener inside the
container and shows what came back, with the instant it was answered as a
link. A snapshot (`snapshot.js`, written by `preboot.mjs` once a container
has booted and gone quiet) starts the live run from a booted server instead
of booting one; history begins at the file's instant. Before writing the
file the tool asks the kernel to flush its block caches and zero its page
pool, and leaves out the decompressed files' buffers and the guest pages no
process can reach; the page refills the files when it continues. That is
what takes Django's file from 75 MB to 39 MB as gzip, and `--brotli 10`
takes it to 29, inflated by `brotli.wasm` — a decoder built from
`crates/brotli` by the fixture and demo scripts, since browsers inflate
gzip natively and brotli not at all.

The page is a store browser with a time axis. The panels come from the
container's own `meta` lens — the worker reads every path the lens
declares that the instant can fill, so a path the kernel adds appears on
the page unasked — and each is titled by the path it read, with the raw
JSON value a click away; a path bar reads any path at the instant in view.
Processes, the process's files (browsed as they stood at the instant),
its descriptors with the paths they were opened by, and the container's
sockets stand in the open; registers, the disassembly from `rip`, the
stack under `rsp`, the memory map and the caches fold under "the
machine". Clicking a process card views that process's paths. The
timeline shows the container's exchanges with the host — every read and
write under `/iso`, with what crossed — beside its syscalls, each placed
at the syscall it was made in, and holds rows for a window around the
present so a run of a million events stays quick. Pinning an instant makes
every panel show what changed since it. Processes are named by what they
were started from and coloured, on their cards, on the timeline's rows
and on a lane strip under the slider that shows which ran when; a syscall
row's paths and descriptors are links into the files, descriptors and net
panels, and clicking a row opens what it is about. Live, the page opens on
the edge box alone and, when the first answer arrives, stands the machine
on the instant the request came in.

Checkpoints are maps of non-zero 4 KiB pages, shared between checkpoints,
each recording only the pages that changed since the one before
(`checkpoints.js`): a container's memory is hundreds of megabytes and
almost all of it is zero or unchanging. Seeking to an instant reconstructs
the nearest checkpoint at or before it and runs, interpreted, to the exact
instruction. Everything the page shows is a
read of the container's own store — the isotope Server Protocol — through
`/iso/server`.

The notebook bridge, validation commands and current limits are described in
[the Jupyter demo documentation](../docs/jupyter-demo.md).
