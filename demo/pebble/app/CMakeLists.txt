# The app the Pebble bench installs to show that it can: built with Pebble
# OS's own app SDK, out of the checkout the firmware is built from (see
# ../build.sh).
cmake_minimum_required(VERSION 3.20)
# Before project(): the SDK selects the toolchain.
find_package(PebbleSDK REQUIRED HINTS $ENV{PEBBLE_SDK})
project(bench C)
pebble_app(SOURCES src/c/main.c)
