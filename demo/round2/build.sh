#!/bin/sh
# Makes the Round 2 bench: the software a Pebble Round 2 is sold with, as
# its makers publish it (release.txt), laid in a flash as the watch has it;
# the watch's first boot, and its pairing with a phone; a container that
# holds that and the bench's front door; and the container baked into a
# module whose kernel runs the watch.
#
#   demo/round2/build.sh <directory for what it fetches> [out-dir]     default web/demo/round2
#
# Nothing of the watch's is built here, and nothing in it is changed. It
# has in it software its makers' suppliers license for use with their own
# chips (see README.md), so what this leaves is for whoever ran it: it is
# not to be published.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
if [ $# -lt 1 ]; then
  echo "usage: demo/round2/build.sh <directory for what it fetches> [out-dir]" >&2
  exit 2
fi
mkdir -p "$1"
release=$(cd "$1" && pwd)
out=${2:-$repo/web/demo/round2}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work="$out/round2-build"
rm -rf "$work/bench"
rm -f "$work/phone.bond"
mkdir -p "$work/bench/apps"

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

echo "build: the watch's software, as published"
python3 -I "$here/image.py" fetch "$here/release.txt" "$release"
python3 -I "$here/image.py" compose "$release" "$work/new.bin"
cp "$release"/firmware_*.elf "$work/bench/pebbleos.elf"
cp "$here/bench.pbw" "$work/bench/apps/"

echo "build: zaqaru and zaqaru-m0"
linux 'cargo build --release -q --manifest-path "$Z/Cargo.toml" --target-dir "$T" -p zaqaru -p zaqaru-armv6m \
  && cp "$T/release/zaqaru-m0" "$W/bench/zaqaru-m0"'

# The first time a watch is turned on it formats its file system, twenty
# megabytes of it, and it has yet to meet its phone. Both are done here, by
# the watch and a phone — with the watch's top button pressed to accept it
# — and the bench has the flash that leaves, and the phone's half of the
# bond.
echo "build: the watch's first boot, and pairing"
linux '"$W/bench/zaqaru-m0" "$W/new.bin" --part sf32lb52j --ms 11000 --phone 5500:pair --press 8500:up:100 \
  --save-flash "$W/flash.bin" --save-bond "$W/phone.bond" >"$W/first-boot.log" 2>&1' || true
grep -q "^faults: 0, resets: 0" "$work/first-boot.log" && [ -s "$work/phone.bond" ] \
  || { tail -40 "$work/first-boot.log" >&2; echo "build: the watch did not come up and pair" >&2; exit 1; }
python3 -I "$here/image.py" zip "$work/flash.bin" "$work/phone.bond" "$work/bench/flash.zip"
rm -f "$work/flash.bin" "$work/new.bin" "$work/phone.bond"

echo "build: the bench image"
cp "$here/Dockerfile" "$here/board" "$work/bench/"
docker build -q --platform linux/amd64 -t zaqaru-round2-bench "$work/bench" >/dev/null
docker save zaqaru-round2-bench -o "$work/bench.tar"

echo "build: the module"
linux '"$T/release/zaqaru" bake "$W/bench.tar" -o "$W/round2.wasm"'
mv "$work/round2.wasm" "$out/round2.wasm"
rm -f "$work/bench.tar"

echo "build: checking the module"
node "$here/check.mjs" "$out/round2.wasm" >/dev/null
echo "bench in $out/round2.wasm"
echo "serve the repository and open web/?module=${out#"$repo/web/"}/round2.wasm&live=80&terminal=80"
