#!/bin/sh
# Tests, also exposed by the root justfile.
#
#   sh scripts/test.sh unit       the page's modules under node --test, and the
#                                 launcher's cache and serving tests
#   sh scripts/test.sh browser [first-demo]
#                                 every built demo in headless Chrome: warmed,
#                                 paused when hidden, and switched between
#   sh scripts/test.sh headless [demo]
#                                 a session held by the debug server and one held
#                                 by headless Chrome, driven by the same tools
#   sh scripts/test.sh watch [demo]
#                                 apps put on a watch from the page, developed
#                                 against it, and run with their JavaScript;
#                                 and the watch talked to
set -eu
cd "$(dirname "$0")/.."

[ "$#" -gt 0 ] || { printf 'usage: sh scripts/test.sh unit | browser [first-demo] | headless [demo] | watch [demo]\n' >&2; exit 2; }
stage=$1
shift

case "$stage" in
  unit)
    node --test web/*.test.mjs
    python3 web/test-demo-build.py
    python3 web/test-serve.py
    python3 web/test-live-app.py
    ;;
  headless) exec node web/test-headless.mjs "$@" ;;
  browser) exec node web/test-switch.mjs "$@" ;;
  watch)
    # One after another: each is a browser and a watch.
    for test in install live companion talk; do node "web/test-$test.mjs" "${1:-round2}"; done
    HEADLESS=1 node web/test-talk.mjs "${1:-round2}"
    ;;
  *) printf 'test: unknown stage: %s\n' "$stage" >&2; exit 2 ;;
esac
