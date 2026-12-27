"""A Pebble Round 2's flash, from what its makers publish: each file laid
where the watch has it, unchanged, behind the table its boot ROM reads.

    image.py fetch LIST DIR               what LIST names, into DIR, checked
    image.py compose DIR OUT              the flash, of the files in DIR
    image.py zip FLASH BOND OUT.zip       a flash and the bond of the phone
                                          it is paired with, most of the
                                          flash being erased
"""

import hashlib
import os
import shutil
import struct
import sys
import urllib.request
import zipfile

SIZE = 32 << 20
BASE = 0x1200_0000
#: Where the resources of the firmware in slot 0 are.
RESOURCES = 0x62_0000


def digest(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest() if hasattr(hashlib, "file_digest") else hashlib.sha256(file.read()).hexdigest()


def fetch(listed, directory):
    """Fetches what is not there already. A file is its sha256, or refused."""
    os.makedirs(directory, exist_ok=True)
    for line in open(listed):
        if not line.strip() or line.startswith("#"):
            continue
        wanted, url = line.split()
        path = os.path.join(directory, url.rsplit("/", 1)[1])
        if os.path.exists(path) and digest(path) == wanted:
            continue
        print(f"build: fetching {url}", flush=True)
        with urllib.request.urlopen(url, timeout=60) as response, open(path + ".part", "wb") as file:
            shutil.copyfileobj(response, file)
        if digest(path + ".part") != wanted:
            os.remove(path + ".part")
            raise SystemExit(f"image: {url} is not the file it was: its sha256 differs")
        os.replace(path + ".part", path)


def table():
    """The flash table (Pebble OS's tools/cmake/sf32lb_ftab.py): the ROM
    starts the image its fourth entry names, the bootloader's slot."""
    bootloader, size = BASE + 0x1_0000, 0x1_0000
    out = bytearray(4096 + 14 * 512 + 16)
    struct.pack_into("<I4I", out, 0, 0x5345_4346, BASE, 0x8000, 0, 0)
    struct.pack_into("<4I", out, 4 + 3 * 16, bootloader, size, bootloader, 0)
    # An image's header for each entry but the first two, blank but for that
    # one's: its size, in blocks of 512 bytes, and to be run where it lies.
    for entry in range(2, 16):
        header = (size, 512, 2) if entry == 3 else (0xFFFF_FFFF, 0, 0)
        struct.pack_into("<IHH", out, 4096 + (entry - 2) * 512, *header)
    # Which image each core runs: that one for the first, none for the rest.
    running = [0xFFFF_FFFF, BASE + 4096 + 512, 0xFFFF_FFFF, 0xFFFF_FFFF]
    struct.pack_into("<4I", out, 4096 + 14 * 512, *running)
    return bytes(out)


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


def compose(directory, out):
    flash = bytearray(b"\xff" * SIZE)
    end = 0
    names = sorted(os.listdir(directory))
    pieces = [(0, table())]
    for name in names:
        path = os.path.join(directory, name)
        if name.endswith(".hex"):
            pieces += [(address - BASE, data) for address, data in records(path)]
        elif name.endswith(".pbz"):
            with zipfile.ZipFile(path) as bundle:
                pieces.append((RESOURCES, bundle.read("system_resources.pbpack")))
    for at, data in pieces:
        if at < 0 or at + len(data) > SIZE:
            raise SystemExit(f"image: {at:#x} is outside the flash")
        if any(byte != 0xFF for byte in flash[at:at + len(data)]):
            raise SystemExit(f"image: two things are to be at {at:#x}")
        flash[at:at + len(data)] = data
        end = max(end, at + len(data))
    open(out, "wb").write(flash[:end])


def pack(flash, bond, out):
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for name, path in (("flash.bin", flash), ("phone.bond", bond)):
            # A date of its own, so that the same flash makes the same file.
            entry = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(entry, open(path, "rb").read())


if __name__ == "__main__":
    {"fetch": fetch, "compose": compose, "zip": pack}[sys.argv[1]](*sys.argv[2:])
