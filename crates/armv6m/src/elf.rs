//! An ELF executable, as far as putting it in flash: where its segments
//! load.
//!
//! A Hubris build hands over a flat image of flash. A Pebble OS build for
//! the emulator hands over the ELF itself, and the emulator loads it:
//! each loadable segment's bytes go to its physical address — code and
//! constants where they run, initialized data behind them, where startup
//! copies it out from — and the vector table is whatever ends up at the
//! start of flash.
//!
//! Only what that takes is read: the header of a 32-bit little-endian
//! ELF, and its program headers.

/// Whether `bytes` is an ELF file at all.
pub fn is_elf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x7fELF")
}

const PT_LOAD: u32 = 1;

/// The loadable segments that have bytes in the file: each one's physical
/// address, and its bytes.
pub fn segments(bytes: &[u8]) -> Result<Vec<(u32, &[u8])>, String> {
    let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or("the ELF file is cut short");
    let half = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap())).ok_or("the ELF file is cut short");
    if !is_elf(bytes) {
        return Err("not an ELF file".into());
    }
    // EI_CLASS 1 is 32-bit, EI_DATA 1 little-endian.
    if bytes.get(4..6) != Some(&[1, 1]) {
        return Err("not a 32-bit little-endian ELF file".into());
    }
    let (phoff, phentsize, phnum) = (word(0x1C)? as usize, half(0x2A)? as usize, half(0x2C)? as usize);
    let mut segments = Vec::new();
    for n in 0..phnum {
        let at = phoff + n * phentsize;
        let (kind, offset, paddr, filesz) = (word(at)?, word(at + 4)? as usize, word(at + 12)?, word(at + 16)? as usize);
        if kind != PT_LOAD || filesz == 0 {
            continue;
        }
        let contents = bytes.get(offset..offset + filesz).ok_or("an ELF segment reaches past the end of the file")?;
        segments.push((paddr, contents));
    }
    Ok(segments)
}

/// The image of a flash at `base`, `size` bytes long, with the file's
/// segments in it, as short as holds them all; what is in none of them is
/// erased. A segment outside the flash is an error: it has nowhere to go.
pub fn flash_image(bytes: &[u8], base: u32, size: usize) -> Result<Vec<u8>, String> {
    let mut image = Vec::new();
    for (paddr, contents) in segments(bytes)? {
        let start = paddr.checked_sub(base).map(|o| o as usize).filter(|&o| o + contents.len() <= size);
        let Some(start) = start else {
            return Err(format!("an ELF segment of {} bytes at 0x{paddr:08x} is outside the flash", contents.len()));
        };
        if image.len() < start + contents.len() {
            image.resize(start + contents.len(), 0xFF);
        }
        image[start..start + contents.len()].copy_from_slice(contents);
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF header and program headers for segments at the given
    /// physical addresses, each followed in the file by its bytes.
    fn elf(segments: &[(u32, u32, &[u8])]) -> Vec<u8> {
        let mut file = vec![0; 0x34 + 0x20 * segments.len()];
        file[..6].copy_from_slice(b"\x7fELF\x01\x01");
        file[0x1C..0x20].copy_from_slice(&0x34u32.to_le_bytes());
        file[0x2A..0x2C].copy_from_slice(&0x20u16.to_le_bytes());
        file[0x2C..0x2E].copy_from_slice(&(segments.len() as u16).to_le_bytes());
        for (n, &(kind, paddr, contents)) in segments.iter().enumerate() {
            let at = 0x34 + 0x20 * n;
            let offset = file.len() as u32;
            for (field, value) in [(0, kind), (4, offset), (12, paddr), (16, contents.len() as u32)] {
                file[at + field..at + field + 4].copy_from_slice(&value.to_le_bytes());
            }
            file.extend_from_slice(contents);
        }
        file
    }

    #[test]
    fn segments_go_to_their_physical_addresses_and_the_rest_is_erased() {
        // Code at the start, data loaded further on, a note that is not
        // loaded, and a segment with nothing in the file (a .bss).
        let file = elf(&[(PT_LOAD, 0x100, b"code"), (PT_LOAD, 0x108, b"data"), (4, 0x200, b"note"), (PT_LOAD, 0x2000_0000, b"")]);
        let image = flash_image(&file, 0x100, 0x1000).unwrap();
        assert_eq!(image, b"code\xff\xff\xff\xffdata");
    }

    #[test]
    fn a_segment_outside_the_flash_is_refused() {
        let file = elf(&[(PT_LOAD, 0x2000_0000, b"data")]);
        assert!(flash_image(&file, 0, 0x1000).unwrap_err().contains("outside the flash"));
        assert!(flash_image(&elf(&[(PT_LOAD, 0xFFE, b"data")]), 0, 0x1000).is_err());
        assert!(flash_image(b"final.bin", 0, 0x1000).is_err());
    }
}
