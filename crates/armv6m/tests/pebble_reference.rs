//! The Pebble machine's registers against what Pebble OS's own emulator
//! says of them.
//!
//! `pebble-reference.txt` is what `qemu-pebble` 10.1.5-pebble24 — the
//! emulator Pebble OS's SDK ships, run as it stands, its source unread —
//! answered a debugger with its CPU held at reset: `demo/pebble/reference/
//! probe.py` asked it `registers.txt`, a fresh emulator for each `machine`
//! line, a word written for each `w` and read for each `r`. Here the same
//! is asked of this machine. An address in `pebble-reference-differs.txt`
//! may read differently, for the reason given there; anything else that
//! does is a failure.

use armv6m::bus::SRAM_BASE;
use armv6m::part::PEBBLE;
use armv6m::Machine;

fn machine() -> Machine {
    let mut image = vec![0u8; 0x200];
    image[0..4].copy_from_slice(&(SRAM_BASE + 0x2000).to_le_bytes());
    image[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    Machine::from_image(PEBBLE, &image).unwrap()
}

fn lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().map(|line| line.split('#').next().unwrap().split_whitespace().collect::<Vec<_>>()).filter(|words| !words.is_empty())
}

#[test]
fn the_registers_read_as_the_reference_emulator_s_do() {
    let known: Vec<&str> = lines(include_str!("pebble-reference-differs.txt")).map(|words| words[0]).collect();
    let mut m = machine();
    let mut name = String::new();
    let mut differs = Vec::new();
    let (mut asked, mut excused) = (0, 0);
    for words in lines(include_str!("pebble-reference.txt")) {
        if words[0] == "machine" {
            m = machine();
            name = words[1..].join(" ");
            continue;
        }
        let address = u32::from_str_radix(words[1], 16).unwrap();
        if words[0] == "w" {
            m.debug_write(address, &u32::from_str_radix(words[2], 16).unwrap().to_le_bytes());
            continue;
        }
        let ours = match m.debug_read(address, 4) {
            Some(bytes) => format!("{:08x}", u32::from_le_bytes(bytes.try_into().unwrap())),
            None => "fault".to_string(),
        };
        asked += 1;
        if ours == words[2] {
        } else if known.contains(&words[1]) {
            excused += 1;
        } else {
            differs.push(format!("{name}: {} reads {} on the reference, {ours} here", words[1], words[2]));
        }
    }
    assert!(asked > 1000, "only {asked} registers asked");
    assert!(differs.is_empty(), "{} of {asked} differ ({excused} more are listed):\n{}", differs.len(), differs.join("\n"));
}
