# Keep command implementations in scripts/; pass arguments without shell interpolation.
set positional-arguments

# Where the command was typed, for a path given to it.
export ZAQARU_FROM := invocation_directory()

# List available commands.
default:
    @just --list

# Serve every demo; on a change, rebuild what it affects and reload the page. `just dev pebble` builds only that one; `just dev round2 PATH` also puts your Pebble app on the watch each time you save it.
dev *args:
    sh scripts/dev.sh watch "$@"

# Serve every demo once, without watching for changes.
serve *args:
    sh scripts/dev.sh serve "$@"

# Build and validate the demos: all (default), django, jupyter, hubris, doom, pebble or round2.
demos *args:
    sh scripts/dev.sh demos "$@"

# Build the zaqaru tool (for example: just build --release).
build *args:
    sh scripts/dev.sh build "$@"

# Format the Rust workspace.
fmt:
    sh scripts/dev.sh fmt

# Run the page's unit tests and the launcher's tests.
test:
    sh scripts/test.sh unit

# Debug a container from the shell, for people and agents: `just debug open pebble`, then `just debug help`.
debug *args:
    @node web/debug.mjs "$@"

# Put the same tools to a session held headless and one held by headless Chrome.
test-headless *args:
    sh scripts/test.sh headless "$@"

# Put apps on a watch in headless Chrome, develop one, and run one with its JavaScript.
test-watch *args:
    sh scripts/test.sh watch "$@"

# Switch between every built demo in headless Chrome, timing each switch.
test-browser *args:
    sh scripts/test.sh browser "$@"
