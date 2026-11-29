#!/bin/sh
# Makes the demo: the nginx + gunicorn + Django image baked into a module,
# and that module booted under Node and written to a snapshot, so that the
# page starts from a listening server. Requires Docker and Node; the first
# build and snapshot compression can take several minutes.
#
#   web/demo.sh [out-dir]      default web/demo
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$repo/web/demo}
demo=${2:-django}
case "$demo" in
    django) image=hello-django; context=demo/hello-django; artifact=hello-django; port=80 ;;
    jupyter) image=zaqaru-jupyter; context=demo/jupyter; artifact=jupyter; port=8888 ;;
    *) echo "Unknown demo: $demo" >&2; exit 2 ;;
esac
mkdir -p "$out"
out=$(cd "$out" && pwd)
echo "demo-progress: Building the amd64 $demo image"
docker build --platform linux/amd64 -q -t "$image" "$repo/$context" >/dev/null
docker save "$image:latest" -o "$out/image.tar"
# The native arena and vDSO build require Linux/x86-64. Reuse the benchmark
# toolchain and caches; only generated Wasm and snapshots run on the host.
echo 'demo-progress: Building and baking Zaqaru in amd64 Linux'
docker build --platform linux/amd64 -t zaqaru-bench \
    -f "$repo/tools/microbench/Dockerfile" "$repo/tools/microbench"
docker run --rm --init --platform linux/amd64 \
    -v "$repo:/work" -v zaqaru-bench-target:/work/target \
    -v zaqaru-bench-cargo:/usr/local/cargo/registry -v "$out:/demo" \
    --entrypoint sh zaqaru-bench -eu -c '
        cargo build --locked --release -p zaqaru
        cargo build --locked --release -p zaqaru-brotli --target wasm32-unknown-unknown
        cp target/wasm32-unknown-unknown/release/brotli.wasm web/brotli.wasm
        target/release/zaqaru bake /demo/image.tar -o "/demo/$1.wasm"
    ' _ "$artifact"
rm -f "$out/image.tar"
# Gzip is quick to build and browsers inflate it natively. The preboot tool
# still offers --brotli for separately prepared bandwidth-optimized artifacts.
if [ "$demo" = jupyter ]; then
    node "$repo/web/preboot.mjs" "$out/$artifact.wasm" "$out/$artifact.snapshot" --publish "$port" --warm-jupyter
else
    node "$repo/web/preboot.mjs" "$out/$artifact.wasm" "$out/$artifact.snapshot" --publish "$port"
fi
# And that what was written answers: Django's page, through nginx.
echo "demo-progress: Validating the $demo snapshot"
if [ "$demo" = jupyter ]; then
    node "$repo/web/check-jupyter.mjs" "$out/$artifact.wasm" "$out/$artifact.snapshot"
else
    node "$repo/web/check-demo.mjs" "$out/$artifact.wasm" "$out/$artifact.snapshot" 80 'GET / HTTP/1.0\r\n\r\n' '<h1>Hello, world!</h1>'
fi
echo "demo in $out: $artifact.wasm, $artifact.snapshot"
