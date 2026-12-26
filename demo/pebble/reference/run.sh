#!/bin/sh
# Asks Pebble OS's own emulator — the `qemu-pebble` in the container Pebble
# OS is built in — what every register of its machine says, and writes the
# answers where the machine here is tested against them
# (crates/armv6m/tests/pebble_reference.rs):
#
#   demo/pebble/reference/run.sh [pebbleos-build-dir]    default target-demo/pebbleos/build
#
# registers.txt is the questions: each device's registers out of reset,
# each written with all ones and with zero, and the sequences that show
# what a register does. The emulator is a black box here — run, and asked
# through its debugger stub; its source is not read, nor any of it copied.
#
# It takes a quarter of an hour: each experiment has a machine of its own.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
build=$(cd "${1:-$repo/target-demo/pebbleos/build}" && pwd)
out=$(mktemp -d)
docker run --rm --platform linux/amd64 \
  -v "$build:/build:ro" -v "$here:/ref:ro" -v "$out:/out" \
  "${PEBBLEOS_BUILDER:-ghcr.io/coredevices/pebbleos-docker:v23}" \
  python3 -I /ref/probe.py /build /ref/registers.txt /out/registers.out
mv "$out/registers.out" "$repo/crates/armv6m/tests/pebble-reference.txt"
rmdir "$out"
echo "wrote crates/armv6m/tests/pebble-reference.txt; cargo test -p zaqaru-armv6m --test pebble_reference compares"
