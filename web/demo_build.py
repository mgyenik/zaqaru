"""Cache the complete validated demo against local inputs and artifact hashes."""

import argparse
import fcntl
import hashlib
import json
from pathlib import Path
import subprocess
import sys


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


def inputs(repo, demo="django"):
    paths = {repo / name for name in (
        "Cargo.toml", "Cargo.lock", "tools/microbench/Dockerfile",
        "web/demo-build.sh", "web/demo_build.py", "web/preboot.mjs",
        "web/check-demo.mjs",
    )}
    if demo == "jupyter":
        paths.update(repo / name for name in ("web/check-jupyter.mjs", "web/virtual-runtime.mjs", "web/virtual-network.mjs"))
    for directory in ("crates", "demo/hello-django" if demo == "django" else "demo/jupyter"):
        paths.update(path for path in (repo / directory).rglob("*")
                     if path.is_file() and "target" not in path.parts)
    paths.update((repo / "web").glob("*.js"))
    return {str(path.relative_to(repo)): digest(path) for path in sorted(paths)}


def artifacts(repo, out, demo="django"):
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


def main():
    repo = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", nargs="?", type=Path)
    parser.add_argument("--demo", choices=("django", "jupyter", "all"), default="django")
    parser.add_argument("--rebuild", action="store_true", help="force a build even when cached")
    args = parser.parse_args()
    if args.demo == "all":
        if args.out:
            parser.error("an output directory requires a single --demo")
        for demo in ("django", "jupyter"):
            status = build(repo, repo / "web/demo" / ("jupyter" if demo == "jupyter" else ""), demo, args.rebuild)
            if status:
                return status
        return 0
    out = (args.out or repo / "web/demo" / ("jupyter" if args.demo == "jupyter" else "")).resolve()
    return build(repo, out, args.demo, args.rebuild)


def build(repo, out, demo, rebuild):
    out.mkdir(parents=True, exist_ok=True)
    with (out / ".build.lock").open("w") as lock:
        print("demo-progress: Checking cached demo artifacts", flush=True)
        fcntl.flock(lock, fcntl.LOCK_EX)
        fingerprint = inputs(repo, demo)
        if not rebuild and current(repo, out, fingerprint, demo):
            print("Using cached validated demo; skipping build, boot and compression.", flush=True)
            return 0
        # Failed or interrupted builds must never leave a valid cache marker.
        (out / "build.json").unlink(missing_ok=True)
        result = subprocess.run(["sh", str(repo / "web/demo-build.sh"), str(out), demo])
        if result.returncode:
            return 1
        if inputs(repo, demo) != fingerprint:
            print("Build inputs changed during the build; rerun to create a valid cache.", file=sys.stderr)
            return 1
        record = {"inputs": fingerprint,
                  "artifacts": {name: digest(path) for name, path in artifacts(repo, out, demo).items()}}
        temporary = out / "build.json.tmp"
        temporary.write_text(json.dumps(record, indent=2) + "\n")
        temporary.replace(out / "build.json")
        print("Validated demo cached, including its compressed snapshot.", flush=True)
        return 0


if __name__ == "__main__":
    sys.exit(main())
