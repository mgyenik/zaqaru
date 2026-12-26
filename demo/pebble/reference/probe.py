"""Asks Pebble OS's own emulator what its registers say.

  probe.py BUILD_DIR SCRIPT OUT

BUILD_DIR is a Pebble OS build for the emulator board (its `pebbleos.elf`
and `qemu_spi_flash.bin`); this runs where `qemu-pebble` is, in the
container Pebble OS is built in (see `run.sh`). SCRIPT is lines of

  machine NAME      a fresh emulator, its CPU held at reset
  w ADDRESS VALUE   a word written, as a debugger writes it
  r ADDRESS         a word read
  run MS            the CPU let go for MS milliseconds of the host's time,
                    and held again

and OUT is SCRIPT with what each `r` read after it — `fault` for none, and
`died` if the emulator went away. The emulator is only ever run and asked:
its source is not read, so that what is learnt from it is how it behaves.
"""
import os, shutil, socket, subprocess, sys, time

build, script, out = sys.argv[1:4]
QEMU = os.environ.get("QEMU_PEBBLE", "/opt/pebbleos-sdk/qemu/bin/qemu-pebble")


class Qemu:
    def __init__(self):
        flash = "/tmp/probe-spi.bin"
        shutil.copy(os.path.join(build, "qemu_spi_flash.bin"), flash)
        self.process = subprocess.Popen([
            QEMU, "-S", "-gdb", "tcp:127.0.0.1:1234", "-display", "none", "-no-reboot", "-monitor", "none",
            "-serial", "null", "-serial", "null", "-serial", "null",
            "-machine", "pebble,psram-size=0x1000000,audiodev=snd0", "-audiodev", "none,id=snd0",
            "-cpu", "cortex-m33", "-m", str(0x80000) + "B",
            "-kernel", os.path.join(build, "pebbleos.elf"),
            "-drive", f"if=mtd,format=raw,file={flash}"], stderr=subprocess.DEVNULL)
        for _ in range(400):
            try:
                self.sock = socket.create_connection(("127.0.0.1", 1234))
                break
            except OSError:
                time.sleep(0.05)
        self.sock.settimeout(5)
        self.sock.sendall(b"+")

    def packet(self, body):
        self.sock.sendall(b"$" + body.encode() + b"#" + b"%02x" % (sum(body.encode()) & 0xFF))
        answer = b""
        while True:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise OSError("gone")
            answer += chunk
            start = answer.find(b"$")
            end = answer.find(b"#", start)
            if start >= 0 and end >= 0 and len(answer) >= end + 3:
                self.sock.sendall(b"+")
                return answer[start + 1:end].decode()

    def read(self, address):
        answer = self.packet(f"m{address:x},4")
        return f"{int.from_bytes(bytes.fromhex(answer), 'little'):08x}" if len(answer) == 8 else "fault"

    def write(self, address, value):
        self.packet(f"M{address:x},4:{value.to_bytes(4, 'little').hex()}")

    def run(self, ms):
        self.sock.sendall(b"$c#63")
        time.sleep(ms / 1000)
        self.sock.sendall(b"\x03")
        answer = b""
        while b"$" not in answer or b"#" not in answer[answer.find(b"$"):] or len(answer) < answer.find(b"#", answer.find(b"$")) + 3:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise OSError("gone")
            answer += chunk
        self.sock.sendall(b"+")

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass
        self.process.kill()
        self.process.wait()


machine = None
with open(out, "w") as log:
    for line in open(script):
        words = line.split("#")[0].split()
        if not words:
            log.write(line)
            continue
        if words[0] == "machine":
            if machine:
                machine.close()
            machine = Qemu()
            log.write(line)
            print(line.strip(), flush=True)
            continue
        if words[0] == "run":
            try:
                machine.run(int(words[1]))
                log.write(line)
            except OSError:
                log.write(f"run {words[1]} died\n")
            continue
        address = int(words[1], 16)
        try:
            if words[0] == "w":
                machine.write(address, int(words[2], 16))
                log.write(f"w {address:08x} {int(words[2], 16):08x}\n")
            else:
                log.write(f"r {address:08x} {machine.read(address)}\n")
        except OSError:
            log.write(f"{words[0]} {address:08x} died\n")
        log.flush()
if machine:
    machine.close()
