# The Pebble bench: a container whose board zaqaru's kernel runs (see
# /etc/zaqaru/board) — a Pebble Round 2 as Pebble OS's emulator board has
# it — with the bench's front door on port 80, in its watch mode. build.sh
# stages what this copies.
#
# Debian-based for glibc, which is the tested libc.
FROM --platform=linux/amd64 debian:bookworm-slim

COPY zaqaru-m0 /usr/local/bin/
COPY firmware.bin flash.bin pebbleos.elf /pebble/
COPY board /etc/zaqaru/board
# The apps the door's `apps` lists, for `install`.
COPY apps /apps

# One malloc arena: see demo/hubris/Dockerfile.
ENV MALLOC_ARENA_MAX=1

EXPOSE 80
CMD ["/usr/local/bin/zaqaru-m0", "door", "--watch"]
