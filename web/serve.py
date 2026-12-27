"""Serve a waiting page immediately, then expose the validated local demo."""

import argparse
import errno
import functools
import html
import http.server
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time
import urllib.parse

# What `--dev` adds to every page: a page left open reloads itself when the
# server it came from is replaced by one restarted on a change (scripts/dev.sh
# watch). It waits for the new server to be ready, so a restart that needs no
# build is not shown the waiting page; a long build is, after two seconds.
RELOAD_SCRIPT = b"""if (window === window.top) {
  const source = new EventSource("/__dev/events");
  let first, timer;
  source.onmessage = ({data}) => {
    const {boot, ready} = JSON.parse(data);
    first ??= boot;
    if (boot === first) return;
    clearTimeout(timer);
    timer = setTimeout(() => location.reload(), ready ? 0 : 2000);
  };
  // An app under development (`just dev round2 PATH`): what has become of it,
  // for this page and the demos' pages in it. They have no connection of
  // their own, as a browser allows a server only six.
  source.addEventListener("app", ({data}) => {
    window.zaqaruApp = JSON.parse(data);
    for (const page of [window, ...Array.from(window.frames)]) page.dispatchEvent(new Event("zaqaru-app"));
  });
}
"""
RELOAD_TAG = b'<script src="/__dev/reload.js"></script>'


DEMO_NAMES = ("all", "django", "jupyter", "hubris", "doom", "pebble", "round2")
WATCHES = ("pebble", "round2")


def main():
    repo = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description="Serve the cached demo; build it when missing or stale.")
    parser.add_argument("what", nargs="*", metavar="port | demo | app",
                        help="the port to serve on (8000), and a demo to build alone, as --demo names one: `pebble`, `8001 pebble`; "
                             "with --dev, also a Pebble app to put on the watch whenever it is built: its project's directory, or a .pbw")
    parser.add_argument("--rebuild", action="store_true", help="rebuild even when the demo is cached")
    parser.add_argument("--demo", choices=DEMO_NAMES, default="all",
                        help="build and check only this demo; the others are served as they were last built, however stale")
    parser.add_argument("--dev", action="store_true",
                        help="reload open pages when the server restarts, and have browsers revalidate every file")
    parser.add_argument("--port-file", type=Path,
                        help="serve on the port recorded here, and record the one served on")
    args = parser.parse_args()
    args.port = 8000
    app = None
    # Paths are from where the command was typed: scripts/dev.sh leaves it.
    typed_in = Path(os.environ.get("ZAQARU_FROM") or ".")
    for word in args.what:
        if word.isdigit():
            args.port = int(word)
        elif word in DEMO_NAMES:
            args.demo = word
        elif (typed_in / word).exists():
            app = (typed_in / word).resolve()
        else:
            parser.error(f"`{word}` is neither a port, nor a demo ({', '.join(DEMO_NAMES)}), nor an app's path")
    live_app = None
    if app:
        import live_app as live_apps  # beside this file
        if not args.dev:
            parser.error("an app is watched by `just dev`, not `just serve`: install it from the page")
        if not live_apps.is_project(app) and app.suffix != ".pbw":
            parser.error(f"`{app}` is neither a Pebble app's project, with its package.json, nor a .pbw")
        if args.demo == "all":
            args.demo = "round2"
        if args.demo not in WATCHES:
            parser.error(f"{args.demo} is not a watch: an app goes on {' or '.join(WATCHES)}")
        live_app = live_apps.LiveApp(app)
    # A restart (scripts/dev.sh watch) stops the server with SIGTERM; the
    # build it started must stop with it.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    port = args.port
    if args.port_file:
        try:
            port = int(args.port_file.read_text())
        except (OSError, ValueError):
            pass
    if not 1 <= port <= 65535:
        parser.error("port must be between 1 and 65535")
    ready = threading.Event()
    started = time.monotonic()
    progress_lock = threading.Lock()
    progress = {"stage": "Starting the build", "since": started, "detail": ""}
    boot = f"{os.getpid()}-{started}"

    def status_text():
        with progress_lock:
            now = time.monotonic()
            return (progress["stage"], progress["detail"],
                    f'{int(now - progress["since"])} s in this stage; '
                    f'{int(now - started)} s total')

    def relay_output(stream):
        for line in stream:
            print(line, end="", flush=True)
            with progress_lock:
                if line.startswith("demo-progress: "):
                    progress.update(stage=line.removeprefix("demo-progress: ").strip(),
                                    since=time.monotonic(), detail="")
                elif line.startswith("preboot: "):
                    progress["detail"] = line.strip()

    class Handler(http.server.SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/favicon.ico":
                self.send_response(204)
                self.end_headers()
                return
            if args.dev and self.path == "/__dev/events":
                return self.dev_events()
            if args.dev and self.path == "/__dev/reload.js":
                return self.send_bytes(RELOAD_SCRIPT, "text/javascript")
            if live_app and urllib.parse.urlsplit(self.path).path == "/__dev/app.pbw":
                return self.send_bytes(live_app.pbw, "application/octet-stream")
            if ready.is_set():
                if args.dev and self.dev_page():
                    return
                return super().do_GET()
            stage, detail, elapsed = status_text()
            page = (
                '<!doctype html><meta charset="utf-8">'
                '<meta http-equiv="refresh" content="3">'
                '<title>Preparing Zaqaru</title><h1>Preparing the demo…</h1>'
                f'<p><strong>{html.escape(stage)}</strong></p>'
                f'<p>{html.escape(elapsed)}</p><p>{html.escape(detail)}</p>'
                '<p>This page will reload automatically when ready. '
                'Full build output is printed in your terminal.</p>'
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(page)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(page)

        def log_request(self, code="-", size="-"):
            # Waiting-page refreshes otherwise drown out actual build progress.
            if ready.is_set() and self.path != "/favicon.ico" and not self.path.startswith("/__dev/"):
                super().log_request(code, size)

        def end_headers(self):
            # Pages, scripts and artifacts edited or rebuilt are fetched
            # again; unchanged ones are answered 304 from their mtime.
            if args.dev:
                self.send_header("Cache-Control", "no-cache")
            super().end_headers()

        def send_bytes(self, body, content_type):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def dev_page(self):
            """Serves an HTML page with the reload script in it."""
            path = Path(self.translate_path(self.path))
            if urllib.parse.urlsplit(self.path).path.endswith("/"):
                path = path / "index.html"
            if path.suffix != ".html" or not path.is_file():
                return False
            page = path.read_bytes()
            page = (page.replace(b"</head>", RELOAD_TAG + b"</head>", 1)
                    if b"</head>" in page else RELOAD_TAG + page)
            self.send_bytes(page, "text/html; charset=utf-8")
            return True

        def dev_events(self):
            """Tells a page which server it is talking to, and again once
            that server is ready; held open, so that a restart is seen as
            the reconnection."""
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            state = lambda: f"data: {json.dumps({'boot': boot, 'ready': ready.is_set()})}\n\n".encode()
            try:
                self.wfile.write(b"retry: 500\n" + state())
                self.wfile.flush()
                if not ready.is_set():
                    while not ready.wait(15):
                        self.wfile.write(b": building\n\n")
                        self.wfile.flush()
                    self.wfile.write(state())
                    self.wfile.flush()
                told = None
                while True:
                    if live_app is None:
                        time.sleep(15)
                    elif news := live_app.wait(told, 15):
                        told = news["number"]
                        self.wfile.write(f"event: app\ndata: {json.dumps(news)}\n\n".encode())
                        self.wfile.flush()
                        continue
                    self.wfile.write(b": alive\n\n")
                    self.wfile.flush()
            except OSError:
                pass

    try:
        server = http.server.ThreadingHTTPServer(
            ("127.0.0.1", port), functools.partial(Handler, directory=str(repo))
        )
    except OSError as error:
        if error.errno != errno.EADDRINUSE:
            print(f"Cannot serve on port {port}: {error}", file=sys.stderr)
            return 1
        print(f"Port {port} is busy; choosing an available port.", flush=True)
        server = http.server.ThreadingHTTPServer(
            ("127.0.0.1", 0), functools.partial(Handler, directory=str(repo))
        )
    port = server.server_address[1]
    if args.port_file:
        args.port_file.write_text(f"{port}\n")
    url = f"http://127.0.0.1:{port}/web/demos.html?demo={'django' if args.demo == 'all' else args.demo}"
    threading.Thread(target=server.serve_forever, daemon=True).start()
    print(f"\nServing on port {port}\nOpen {url}", flush=True)
    print("Preparing demo assets; the page will reload when ready. Ctrl-C stops the server.\n", flush=True)
    build = None
    try:
        command = ["sh", str(repo / "web/demo.sh"), "--demo", args.demo]
        if args.rebuild:
            command.append("--rebuild")
        build = subprocess.Popen(command, start_new_session=True,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                 text=True, errors="replace")
        output = threading.Thread(target=relay_output, args=(build.stdout,), daemon=True)
        output.start()
        while True:
            try:
                status = build.wait(timeout=10)
                break
            except subprocess.TimeoutExpired:
                stage, detail, elapsed = status_text()
                print(f"demo: {stage} ({elapsed})", flush=True)
        output.join()
        if status:
            print(f"Demo build failed (exit {status}); stopping server.", file=sys.stderr)
            return 1
        ready.set()
        if live_app:
            print(f"\nWatching {live_app.path}: each build of it goes on the watch in the open page.", flush=True)
            live_app.start()
        if args.demo == "all":
            print(f"\nDemos ready: {url}\nSwitch between Django, Jupyter, Hubris, Doom, the Pebble emulator board and the Pebble Round 2 with the page's demo picker.", flush=True)
        else:
            print(f"\nThe {args.demo} demo is ready: {url}\nThe other demos are served as they were last built.", flush=True)
        threading.Event().wait()
    except KeyboardInterrupt:
        return 0
    finally:
        if live_app:
            live_app.stop()
        if build is not None and build.poll() is None:
            os.killpg(build.pid, signal.SIGTERM)
            build.wait()
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    sys.exit(main())
