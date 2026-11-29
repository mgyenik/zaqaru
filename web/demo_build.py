"""Cache the complete validated demos against local inputs and artifact hashes."""

import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

DEMOS = ("django", "jupyter", "hubris", "doom")

# The Hubris the board demos are built from: the `doom` branch of the fork,
# which is Hubris's master and the Doom app on it.
HUBRIS_REMOTE = os.environ.get("ZAQARU_HUBRIS_REMOTE", "https://github.com/akesling/hubris.git")
HUBRIS_COMMIT = "948b315b374466758e20fa304d994b9788c2ba84"

# What making and checking a snapshot runs: preboot.mjs and the checks, and
# the modules they import. The rest of web/ is the page, which can change
# without the artifacts going stale.
SNAPSHOT_SCRIPTS = (
    "web/preboot.mjs", "web/check-demo.mjs", "web/check-jupyter.mjs",
    "web/brotli.js", "web/checkpoints.js", "web/snapshot.js", "web/zaqaru.js",
    "web/virtual-runtime.mjs", "web/virtual-network.mjs",
)


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


def wad(repo):
    """The shareware Doom WAD: DOOM_WAD, or demo/doom/doom1.wad. Not in the
    repository, so a build without one leaves Doom out."""
    path = Path(os.environ.get("DOOM_WAD", repo / "demo/doom/doom1.wad"))
    return path if path.is_file() else None


def output(repo, demo):
    return repo / "web/demo" / ("" if demo == "django" else demo)


def inputs(repo, demo="django"):
    paths = {repo / name for name in (
        "Cargo.toml", "Cargo.lock", "web/demo_build.py",
    )}
    directories = ["crates"]
    if demo in ("django", "jupyter"):
        paths.update(repo / name for name in (
            "tools/microbench/Dockerfile", "web/demo-build.sh", *SNAPSHOT_SCRIPTS))
        directories.append("demo/hello-django" if demo == "django" else "demo/jupyter")
    else:
        directories.append("demo/hubris")
        if demo == "doom":
            directories.append("demo/doom")
    for directory in directories:
        paths.update(path for path in (repo / directory).rglob("*")
                     if path.is_file() and "target" not in path.parts and path.suffix != ".wad")
    if demo in ("hubris", "doom"):
        # The host the bench's check runs under; the page has no part in it.
        paths.add(repo / "web/zaqaru.js")
    record = {str(path.relative_to(repo)): digest(path) for path in sorted(paths)}
    if demo in ("hubris", "doom"):
        record["hubris"] = HUBRIS_COMMIT
    if demo == "doom":
        record["doom1.wad"] = digest(wad(repo))
    return record


def artifacts(repo, out, demo="django"):
    if demo in ("hubris", "doom"):
        return {"module": out / f"{demo}.wasm"}
    name = "hello-django" if demo == "django" else "jupyter"
    return {"module": out / f"{name}.wasm",
            "snapshot": out / f"{name}.snapshot",
            "decoder": repo / "web/brotli.wasm"}


def current(repo, out, fingerprint, demo="django"):
    try:
        record = json.loads((out / "build.json").read_text())
        return (record["inputs"] == fingerprint and record["artifacts"] ==
                {name: digest(path) for name, path in artifacts(repo, out, demo).items()})
    except (OSError, ValueError, KeyError, TypeError):
        return False


def hubris_checkout(repo):
    """A checkout of Hubris at HUBRIS_COMMIT, kept between builds so that its
    target directory is; anything else in it is put back."""
    path = repo / "target-demo/hubris"
    git = lambda *args: subprocess.run(["git", "-C", str(path), *args], check=True)
    if not (path / ".git").exists():
        print(f"demo-progress: Cloning Hubris from {HUBRIS_REMOTE}", flush=True)
        path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "clone", "-q", "--no-checkout", HUBRIS_REMOTE, str(path)], check=True)
    head = subprocess.run(["git", "-C", str(path), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    if head != HUBRIS_COMMIT:
        if subprocess.run(["git", "-C", str(path), "cat-file", "-e", HUBRIS_COMMIT + "^{commit}"],
                          stderr=subprocess.DEVNULL).returncode:
            git("fetch", "-q", "origin", HUBRIS_COMMIT)
        git("checkout", "-q", "--force", "--detach", HUBRIS_COMMIT)
    git("clean", "-q", "-fd")
    return path


def build_command(repo, out, demo):
    if demo in ("django", "jupyter"):
        return ["sh", str(repo / "web/demo-build.sh"), str(out), demo], {}
    hubris = str(hubris_checkout(repo))
    # The bench's replay and idle checks take minutes each; the launcher
    # checks that the bench answers.
    env = {"QUICK_CHECK": "1"}
    if demo == "hubris":
        return ["sh", str(repo / "demo/hubris/build.sh"), hubris, str(out)], env
    env["HUMILITY"] = str(output(repo, "hubris") / "hubris-build/bench/humility")
    return ["sh", str(repo / "demo/doom/build.sh"), hubris, str(wad(repo)), str(out)], env


def run(command, env, demo):
    """Runs a build, relaying the board builds' own `build: …` steps as the
    launcher's progress."""
    process = subprocess.Popen(command, env={**os.environ, **env}, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True, errors="replace")
    for line in process.stdout:
        if line.startswith("build: "):
            line = f"demo-progress: {demo.capitalize()}: {line.removeprefix('build: ')}"
        print(line, end="", flush=True)
    return process.wait()


def main():
    repo = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", nargs="?", type=Path)
    parser.add_argument("--demo", choices=(*DEMOS, "all"), default="django")
    parser.add_argument("--rebuild", action="store_true", help="force a build even when cached")
    args = parser.parse_args()
    if args.demo == "all":
        if args.out:
            parser.error("an output directory requires a single --demo")
        for demo in DEMOS:
            if demo == "doom" and not wad(repo):
                print("No Doom WAD (demo/doom/doom1.wad, or DOOM_WAD): leaving Doom out.", flush=True)
                continue
            status = build(repo, output(repo, demo), demo, args.rebuild)
            # The board demos need Hubris's toolchain as well: without it,
            # the others are still served, and the page leaves them out.
            if status and demo in ("hubris", "doom"):
                print(f"The {demo} demo did not build; serving the others without it.", flush=True)
            elif status:
                return status
        return 0
    if args.demo == "doom" and not wad(repo):
        parser.error("Doom needs the shareware WAD at demo/doom/doom1.wad, or named by DOOM_WAD")
    if args.demo == "doom" and not (output(repo, "hubris") / "hubris-build/bench/humility").exists():
        # Doom's bench takes the Hubris bench's Humility.
        status = build(repo, output(repo, "hubris"), "hubris", False)
        if status:
            return status
    out = (args.out or output(repo, args.demo)).resolve()
    return build(repo, out, args.demo, args.rebuild)


def build(repo, out, demo, rebuild):
    out.mkdir(parents=True, exist_ok=True)
    with (out / ".build.lock").open("w") as lock:
        print(f"demo-progress: Checking cached {demo} artifacts", flush=True)
        fcntl.flock(lock, fcntl.LOCK_EX)
        fingerprint = inputs(repo, demo)
        if not rebuild and current(repo, out, fingerprint, demo):
            print(f"Using cached validated {demo} demo; skipping its build.", flush=True)
            return 0
        # Failed or interrupted builds must never leave a valid cache marker.
        (out / "build.json").unlink(missing_ok=True)
        command, env = build_command(repo, out, demo)
        if run(command, env, demo):
            return 1
        if inputs(repo, demo) != fingerprint:
            print("Build inputs changed during the build; rerun to create a valid cache.", file=sys.stderr)
            return 1
        record = {"inputs": fingerprint,
                  "artifacts": {name: digest(path) for name, path in artifacts(repo, out, demo).items()}}
        temporary = out / "build.json.tmp"
        temporary.write_text(json.dumps(record, indent=2) + "\n")
        temporary.replace(out / "build.json")
        print(f"Validated {demo} demo cached.", flush=True)
        return 0


if __name__ == "__main__":
    sys.exit(main())
