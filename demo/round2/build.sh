#!/bin/sh
# Makes the Round 2 bench: Pebble OS built for the watch itself
# (getafix@dvt2), its flash as the watch has it, a container that holds
# that and the bench's front door, and the container baked into a module
# whose kernel runs the watch.
#
#   demo/round2/build.sh <pebbleos-checkout> [out-dir]     default web/demo/round2
#
# demo/pebble/build.sh says what the checkout and the containers are; the
# two demos share a checkout, and each keeps a build directory of its own.
#
# Two files of Pebble OS's are left out of the build, and headers in
# stand-in/ take their places: the patch to the Bluetooth processor's ROM,
# and the touch controller's firmware. Their makers license them for use
# with their own chips, and this is not one. Neither is missed: the
# processor and the controller are modelled at what the firmware sees of
# them, and run no code.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
if [ $# -lt 1 ]; then
  echo "usage: demo/round2/build.sh <pebbleos-checkout> [out-dir]" >&2
  exit 2
fi
pebbleos=$(cd "$1" && pwd)
out=${2:-$repo/web/demo/round2}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work="$out/round2-build"
rm -rf "$work/bench"
mkdir -p "$work/bench/apps" "$work/pebbleos"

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

echo "build: Pebble OS, getafix@dvt2 (the first build takes a while)"
nonfree=third_party/nonfree/pebbleos-nonfree
docker run --rm --platform linux/amd64 --user "$(id -u):$(id -g)" -e HOME=/tmp/home \
  -v "$pebbleos:/src" -v "$work/pebbleos:/src/build" \
  -v "$here/stand-in/lcpu_patch_rev_b.h:/src/$nonfree/sf32lb52/lcpu_patch_rev_b.h:ro" \
  -v "$here/stand-in/cst816_fw.h:/src/$nonfree/cst816/getafix/cst816_fw.h:ro" \
  -v "$repo/demo/pebble/app:/app:ro" -v "$work:/w" -w /src \
  "${PEBBLEOS_BUILDER:-ghcr.io/coredevices/pebbleos-docker:v23}" bash -euc '
    mkdir -p "$HOME"
    git config --global --add safe.directory "*"
    python3 -m venv /tmp/venv && . /tmp/venv/bin/activate
    pip install -q -U pip && pip install -q -r requirements.txt
    # Its logs as text: the watch'"'"'s own build logs numbers, for tools to
    # look up.
    [ -f build/build.ninja ] || pbl configure --board getafix@dvt2 -DCONFIG_LOG_HASHED=n pebble/apps/normal
    pbl build && pbl bundle
    # And the app of the bench, with the app SDK of the same checkout.
    pbl build sdk
    export PATH="${PEBBLEOS_SDK_ROOT:-/opt/pebbleos-sdk}/arm-pebbleos-eabi/bin:$PATH"
    rm -rf /w/app
    PEBBLE_SDK=/src/build/sdk cmake -S /app -B /w/app -G Ninja
    cmake --build /w/app' >"$work/pebbleos.log" 2>&1 \
  || { tail -40 "$work/pebbleos.log" >&2; echo "build: Pebble OS did not build; all of it is in $work/pebbleos.log" >&2; exit 1; }
cp "$work/pebbleos/pebbleos.elf" "$work/bench/pebbleos.elf"
cp "$work/app/app.pbw" "$work/bench/apps/bench.pbw"
# The resources go in the bank beside firmware slot 0's.
python3 "$here/image.py" compose "$work/new.bin" \
  "$work/pebbleos/images/bootloader.hex" "$work/pebbleos/ftab.hex" "$work/pebbleos/pebbleos.hex" \
  "$work/pebbleos/system_resources.pbpack@0x620000"

echo "build: zaqaru and zaqaru-m0"
linux 'cargo build --release -q --manifest-path "$Z/Cargo.toml" --target-dir "$T" -p zaqaru -p zaqaru-armv6m \
  && cp "$T/release/zaqaru-m0" "$W/bench/zaqaru-m0"'

# The first time a watch is turned on it formats its file system, twenty
# megabytes of it. That is done here, by the watch, and the bench has the
# flash it leaves.
echo "build: the watch's first boot"
linux '"$W/bench/zaqaru-m0" "$W/new.bin" --part sf32lb52j --ms 5200 --save-flash "$W/flash.bin" >"$W/first-boot.log" 2>&1'
grep -q "^faults: 0, resets: 0" "$work/first-boot.log" \
  || { tail -40 "$work/first-boot.log" >&2; echo "build: the watch did not come up" >&2; exit 1; }
python3 "$here/image.py" zip "$work/flash.bin" "$work/bench/flash.zip"
rm -f "$work/flash.bin" "$work/new.bin"

echo "build: the bench image"
cp "$here/Dockerfile" "$here/board" "$work/bench/"
docker build -q --platform linux/amd64 -t zaqaru-round2-bench "$work/bench" >/dev/null
docker save zaqaru-round2-bench -o "$work/bench.tar"

echo "build: the module"
linux '"$T/release/zaqaru" bake "$W/bench.tar" -o "$W/round2.wasm"'
mv "$work/round2.wasm" "$out/round2.wasm"
rm -f "$work/bench.tar"

echo "build: checking the module"
node "$repo/demo/pebble/check.mjs" "$out/round2.wasm" >/dev/null
echo "bench in $out/round2.wasm"
echo "serve the repository and open web/?module=${out#"$repo/web/"}/round2.wasm&live=80&terminal=80"
