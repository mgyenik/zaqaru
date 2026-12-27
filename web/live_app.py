"""An app under development, built whenever its source is saved.

`web/serve.py --dev` watches one and tells the open page of each build, which
puts it on the watch without a reload. The app is a project directory, built
with the Pebble SDK's own `pebble build`, or a .pbw that something else builds.
"""

import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import threading

POLL = 0.3  # seconds between looks at the source
SAID_LINES = 12  # of what a failed build said, for the page
# What a build writes, and what no build reads.
SKIPPED = {"build", "node_modules", "__pycache__"}


def is_project(path):
    return path.is_dir() and any((path / name).is_file() for name in ("package.json", "appinfo.json"))


def stamp(path):
    """What there is of an app's source, so that a change to it is seen."""
    seen = {}

    def look(file):
        try:
            stat = os.stat(file)
            seen[file] = (stat.st_mtime_ns, stat.st_size)
        except OSError:
            pass  # gone since it was listed, or an editor's dangling link

    if not path.is_dir():
        look(str(path))
        return seen
    for directory, names, files in os.walk(path):
        names[:] = [name for name in names if name not in SKIPPED and not name.startswith(".")]
        for name in files:
            # Not the build system's lock files, nor an editor's.
            if not name.startswith("."):
                look(os.path.join(directory, name))
    return seen


def what_went_wrong(output):
    """The lines of a failed build worth showing: its errors, or its last."""
    lines = [line.rstrip() for line in re.sub(r"\x1b\[[0-9;]*m", "", output).splitlines() if line.strip()]
    errors = [line for line in lines if re.search(r"\berror\b\s*:", line, re.IGNORECASE)]
    return "\n".join(errors[:SAID_LINES] or lines[-SAID_LINES:]) or "it said nothing"


class LiveApp:
    """Builds an app each time its source changes. `state` is the last thing
    to have happened to it, numbered; `pbw` is the last build that worked."""

    def __init__(self, path, command=("pebble", "build")):
        self.path = path
        self.name = path.name.removesuffix(".pbw")
        self.command = command
        self.changed = threading.Condition()
        self.state = {"number": 0, "name": self.name, "state": "building", "built": 0, "text": ""}
        self.pbw = b""
        self.stopping = threading.Event()
        self.process = None
        self.thread = threading.Thread(target=self.run, daemon=True)

    def start(self):
        self.thread.start()

    def stop(self):
        self.stopping.set()
        process = self.process
        if process is not None and process.poll() is None:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        self.thread.join(timeout=5)

    def wait(self, number, timeout):
        """The state once it is no longer the one numbered; None if it still
        is after `timeout` seconds."""
        with self.changed:
            if self.changed.wait_for(lambda: self.state["number"] != number, timeout):
                return self.state
        return None

    def say(self, state, text="", pbw=None):
        with self.changed:
            number = self.state["number"] + 1
            built = self.state["built"]
            if pbw is not None:
                self.pbw, built = pbw, number
            self.state = {"number": number, "name": self.name, "state": state, "built": built, "text": text}
            self.changed.notify_all()
        print(f"app: {self.name} {state}" + (f"\n{text}" if text else ""), flush=True)

    def run(self):
        built = None
        while not self.stopping.is_set():
            now = stamp(self.path)
            # Saving many files, or a large one, is over once two looks agree.
            if now != built and not self.stopping.wait(POLL) and stamp(self.path) == now:
                built = now
                try:
                    self.build()
                except OSError as error:
                    self.say("failed", str(error))
            self.stopping.wait(POLL)

    def build(self):
        if not self.path.is_dir():
            pbw = self.path.read_bytes()
            # A zip ends with its directory: one half written does not.
            if b"PK\x05\x06" in pbw[-65557:]:
                self.say("built", pbw=pbw)
            return
        if shutil.which(self.command[0]) is None:
            return self.say("failed", f"`{self.command[0]}`, the Pebble SDK's tool, is not on the PATH")
        self.say("building")
        self.process = subprocess.Popen(self.command, cwd=self.path, start_new_session=True, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
        output, _ = self.process.communicate()
        if self.stopping.is_set():
            return
        if self.process.returncode:
            print(output, end="", flush=True)
            return self.say("failed", what_went_wrong(output))
        made = sorted((self.path / "build").glob("*.pbw"), key=lambda file: file.stat().st_mtime_ns)
        if not made:
            return self.say("failed", "the build made no .pbw")
        self.say("built", pbw=made[-1].read_bytes())
