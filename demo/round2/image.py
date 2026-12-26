"""A Pebble Round 2's flash, from what Pebble OS's build leaves: each file
laid where the watch has it, and the whole zipped, most of it being erased.

    image.py compose OUT FILE.hex... FILE@OFFSET...
    image.py zip FLASH OUT.zip

A .hex says its own addresses; a file after `@` goes at that offset.
"""

import sys
import zipfile

SIZE = 32 << 20
BASE = 0x1200_0000


def records(path):
    """An Intel HEX file's data: (address, bytes) each."""
    high = 0
    for line in open(path):
        if not line.startswith(":"):
            continue
        record = bytes.fromhex(line.strip()[1:])
        if sum(record) & 0xFF:
            raise SystemExit(f"image: {path}: a record's checksum is wrong")
        address, kind, data = record[1] << 8 | record[2], record[3], record[4:-1]
        if kind == 4:
            high = int.from_bytes(data, "big") << 16
        elif kind == 2:
            high = int.from_bytes(data, "big") << 4
        elif kind == 0:
            yield high + address, data


def compose(out, *files):
    flash = bytearray(b"\xff" * SIZE)
    end = 0
    for name in files:
        path, _, offset = name.partition("@")
        if offset:
            pieces = [(int(offset, 0), open(path, "rb").read())]
        else:
            pieces = [(address - BASE, data) for address, data in records(path)]
        for at, data in pieces:
            if at < 0 or at + len(data) > SIZE:
                raise SystemExit(f"image: {path}: {at:#x} is outside the flash")
            flash[at:at + len(data)] = data
            end = max(end, at + len(data))
    open(out, "wb").write(flash[:end])


def pack(flash, out):
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        # A date of its own, so that the same flash makes the same file.
        entry = zipfile.ZipInfo("flash.bin", (2026, 1, 1, 0, 0, 0))
        entry.compress_type = zipfile.ZIP_DEFLATED
        archive.writestr(entry, open(flash, "rb").read())


{"compose": compose, "zip": pack}[sys.argv[1]](*sys.argv[2:])
