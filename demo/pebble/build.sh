#!/bin/sh
# Makes the Pebble bench: Pebble OS built for its emulator board as a
# Pebble Round 2, a container that holds its two flash images and the
# bench's front door, and that container baked into a module whose kernel
# runs the watch.
#
#   demo/pebble/build.sh <pebbleos-checkout> [out-dir]     default web/demo
#
# The checkout is of https://github.com/coredevices/PebbleOS with its
# submodules; web/demo_build.py keeps one at the commit it names. Then
# serve the repository and open
#
#   web/?module=demo/pebble.wasm&live=80&terminal=80
#
# Click the watch's screen and use the arrow keys — left is back, right is
# select — or touch it with the pointer.
#
# Pebble OS is built in the container its own CI builds it in, which holds
# its toolchain; PEBBLEOS_BUILDER names another. With PEBBLE_FIRMWARE and
# PEBBLE_FLASH naming an internal flash image (flat, or an ELF) and an
# external one already built — a CI artifact's, an SDK's — nothing of
# Pebble OS is built and the checkout is not looked at; PEBBLE_ELF then
# names the firmware's ELF, for its symbols and DWARF, if there is one;
# and PEBBLE_APPS a directory of .pbw files for the bench to offer, in
# place of the one built here (app/, with the checkout's app SDK).
#
# Like demo/hubris/build.sh, zaqaru and the door are built as Linux x86-64
# programs, in a container made from demo/hubris/builder.Dockerfile when
# this is not such a host.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
if [ $# -lt 1 ]; then
  echo "usage: demo/pebble/build.sh <pebbleos-checkout> [out-dir]" >&2
  exit 2
fi
out=${2:-$repo/web/demo}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work="$out/pebble-build"
mkdir -p "$work/bench"

if [ "$(uname -s)-$(uname -m)" = Linux-x86_64 ]; then
  linux() { Z="$repo" W="$work" T="$repo/target" sh -euc "$1"; }
else
  builder="zaqaru-hubris-builder:$(git hash-object "$repo/demo/hubris/builder.Dockerfile" | cut -c1-12)"
  docker image inspect "$builder" >/dev/null 2>&1 \
    || docker build -q --platform linux/amd64 -t "$builder" -f "$repo/demo/hubris/builder.Dockerfile" "$repo/demo/hubris" >/dev/null
  linux() {
    docker run --rm --platform linux/amd64 \
      -v zaqaru-hubris-cargo:/usr/local/cargo/registry \
      -v "$repo:/z" -v "$work:/w" -e Z=/z -e W=/w -e T=/z/target-linux \
      "$builder" sh -euc "$1"
  }
fi

if [ -n "${PEBBLE_FIRMWARE:-}" ] && [ -n "${PEBBLE_FLASH:-}" ]; then
  echo "build: Pebble OS, as built: $PEBBLE_FIRMWARE"
  cp "$PEBBLE_FIRMWARE" "$work/bench/firmware.bin"
  cp "$PEBBLE_FLASH" "$work/flash.bin"
  rm -f "$work/bench/pebbleos.elf"
  [ -z "${PEBBLE_ELF:-}" ] || cp "$PEBBLE_ELF" "$work/bench/pebbleos.elf"
  rm -rf "$work/bench/apps"
  mkdir -p "$work/bench/apps"
  [ -z "${PEBBLE_APPS:-}" ] || cp "$PEBBLE_APPS"/*.pbw "$work/bench/apps/"
else
  pebbleos=$(cd "$1" && pwd)
  echo "build: Pebble OS, qemu_pebble/m33 as a Round 2 (the first build takes a while)"
  # As Pebble OS's own CI builds its emulator images (its
  # .github/workflows/build-qemu.yml), as whoever runs this, so that what
  # it leaves in the checkout is theirs.
  docker run --rm --platform linux/amd64 --user "$(id -u):$(id -g)" -e HOME=/tmp/home \
    -v "$pebbleos:/src" -v "$here/app:/app:ro" -v "$work:/w" -w /src "${PEBBLEOS_BUILDER:-ghcr.io/coredevices/pebbleos-docker:v23}" bash -euc '
      mkdir -p "$HOME"
      git config --global --add safe.directory "*"
      python3 -m venv /tmp/venv && . /tmp/venv/bin/activate
      pip install -q -U pip && pip install -q -r requirements.txt
      [ -f build/build.ninja ] || pbl configure --board qemu_pebble/m33 -DCONFIG_PLATFORM_GABBRO=y pebble/apps/normal
      pbl build qemu_image_micro qemu_image_spi
      # And the app of the bench, with the app SDK of the same checkout.
      pbl build sdk
      export PATH="${PEBBLEOS_SDK_ROOT:-/opt/pebbleos-sdk}/arm-pebbleos-eabi/bin:$PATH"
      rm -rf /w/app
      PEBBLE_SDK=/src/build/sdk cmake -S /app -B /w/app -G Ninja
      cmake --build /w/app' >"$work/pebbleos.log" 2>&1 \
    || { tail -40 "$work/pebbleos.log" >&2; echo "build: Pebble OS did not build; all of it is in $work/pebbleos.log" >&2; exit 1; }
  cp "$pebbleos/build/qemu_micro_flash.bin" "$work/bench/firmware.bin"
  cp "$pebbleos/build/qemu_spi_flash.bin" "$work/flash.bin"
  cp "$pebbleos/build/pebbleos.elf" "$work/bench/pebbleos.elf"
  rm -rf "$work/bench/apps"
  mkdir -p "$work/bench/apps"
  if [ -n "${PEBBLE_APPS:-}" ]; then
    cp "$PEBBLE_APPS"/*.pbw "$work/bench/apps/"
  else
    cp "$work/app/app.pbw" "$work/bench/apps/bench.pbw"
  fi
fi
# The external flash is 32 MiB, most of it erased: what follows the last
# byte written is left off, and the board has it erased again.
python3 -c 'import sys; open(sys.argv[2], "wb").write(open(sys.argv[1], "rb").read().rstrip(b"\xff"))' \
  "$work/flash.bin" "$work/bench/flash.bin"
rm -f "$work/flash.bin"

echo "build: zaqaru and zaqaru-m0"
linux 'cargo build --release -q --manifest-path "$Z/Cargo.toml" --target-dir "$T" -p zaqaru -p zaqaru-armv6m \
  && cp "$T/release/zaqaru-m0" "$W/bench/zaqaru-m0"'

echo "build: the bench image"
cp "$here/Dockerfile" "$here/board" "$work/bench/"
# Without the firmware's ELF there is nothing to say what its memory is.
if [ ! -f "$work/bench/pebbleos.elf" ]; then
  grep -v '^archive ' "$here/board" > "$work/bench/board"
  : > "$work/bench/pebbleos.elf"
fi
docker build -q --platform linux/amd64 -t zaqaru-pebble-bench "$work/bench" >/dev/null
docker save zaqaru-pebble-bench -o "$work/bench.tar"

echo "build: the module"
linux '"$T/release/zaqaru" bake "$W/bench.tar" -o "$W/pebble.wasm"'
mv "$work/pebble.wasm" "$out/pebble.wasm"
rm -f "$work/bench.tar"

# And that what was written is a watch: its face drawn, and a button
# pressed at the door taking it somewhere else.
echo "build: checking the module"
node "$here/check.mjs" "$out/pebble.wasm" >/dev/null
echo "bench in $out/pebble.wasm"
# The page takes the module's path from web/.
echo "serve the repository and open web/?module=${out#"$repo/web/"}/pebble.wasm&live=80&terminal=80"
