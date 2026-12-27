#!/bin/sh
# Local development commands, also exposed by the root justfile.
set -eu
# Where the command was typed, for a path given to it.
export ZAQARU_FROM="${ZAQARU_FROM:-$PWD}"
cd "$(dirname "$0")/.."

usage() {
  printf 'usage: sh scripts/dev.sh <command> [arguments]\n'
  printf 'commands: watch serve demos build fmt\n'
}

[ "$#" -gt 0 ] || { usage >&2; exit 2; }
command=$1
shift

case "$command" in
  watch)
    command -v watchexec >/dev/null 2>&1 || {
      printf 'dev: install watchexec (brew install watchexec or cargo install --locked watchexec-cli)\n' >&2
      exit 1
    }
    # Keep an automatically selected port across restarts so open tabs survive.
    port_file=$(mktemp "${TMPDIR:-/tmp}/zaqaru-dev-port.XXXXXX")
    trap 'rm -f "$port_file"' EXIT
    # Every restart reruns the cached build, which rebuilds only the demos
    # whose inputs changed (web/demo_build.py); a page edit rebuilds none.
    # Watch sources, not the artifacts the build writes into web/demo/; Git's
    # ignores leave out target directories and the WAD.
    watchexec --restart --debounce 300ms --stop-signal TERM \
      --stop-timeout 30s --shell none \
      --watch crates --watch demo --watch web --watch tools/microbench \
      --watch Cargo.toml --watch Cargo.lock \
      --ignore 'web/demo/**' --ignore 'web/fixture/**' --ignore '**/__pycache__/**' \
      -- sh scripts/dev.sh serve --dev --port-file "$port_file" "$@"
    exit 0
    ;;
  serve) exec python3 web/serve.py "$@" ;;
  demos)
    demo=${1:-all}
    [ "$#" -eq 0 ] || shift
    exec python3 web/demo_build.py --demo "$demo" "$@"
    ;;
  build) exec cargo build --locked -p zaqaru "$@" ;;
  fmt)
    [ "$#" -eq 0 ] || { printf 'dev: fmt takes no arguments\n' >&2; exit 2; }
    exec cargo fmt --all
    ;;
  -h | --help | help) usage ;;
  *) printf 'dev: unknown command: %s\n' "$command" >&2; usage >&2; exit 2 ;;
esac
