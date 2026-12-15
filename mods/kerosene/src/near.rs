//! Memory near the title image. PengVIn holds the whole address space around the title for
//! its own allocator, and its `alloc_near_stub` seals one read-execute page; a stub that
//! keeps data in the page after its code needs two. The title's own `VirtualAlloc` (PengVIn's,
//! bound in the title's import table) reserves them through that same allocator.
use std::ops::Range;

/// Windows' allocation granularity: where a reservation may start.
pub const GRANULE: usize = 64 << 10;
/// What a `rel32` from the site reaches, less room for the stub itself.
const REACH: usize = (1 << 31) - (1 << 20);

fn read_u16(read: &dyn Fn(usize, &mut [u8]) -> bool, at: usize) -> Option<u16> {
    let mut b = [0; 2];
    read(at, &mut b).then(|| u16::from_le_bytes(b))
}

fn read_u32(read: &dyn Fn(usize, &mut [u8]) -> bool, at: usize) -> Option<u32> {
    let mut b = [0; 4];
    read(at, &mut b).then(|| u32::from_le_bytes(b))
}

fn read_u64(read: &dyn Fn(usize, &mut [u8]) -> bool, at: usize) -> Option<u64> {
    let mut b = [0; 8];
    read(at, &mut b).then(|| u64::from_le_bytes(b))
}

/// The bound address of the function `name` that a PE32+ image imports by name, read from
/// its import address table.
pub fn find_import(read: &dyn Fn(usize, &mut [u8]) -> bool, base: usize, name: &[u8]) -> Option<usize> {
    let lfanew = read_u32(read, base + 0x3C)? as usize;
    if !(0x40..=0x1000).contains(&lfanew) || read_u32(read, base + lfanew)? != 0x4550 {
        return None;
    }
    let optional = base + lfanew + 0x18;
    if read_u16(read, optional)? != 0x20B {
        return None;
    }
    // DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT].
    let imports = read_u32(read, optional + 0x70 + 8)? as usize;
    if imports == 0 {
        return None;
    }
    let mut want = name.to_vec();
    want.push(0);
    for d in 0..4096 {
        let desc = base + imports + d * 20;
        let lookup = read_u32(read, desc)? as usize;
        let dll = read_u32(read, desc + 12)?;
        let bound = read_u32(read, desc + 16)? as usize;
        if lookup == 0 && dll == 0 && bound == 0 {
            break;
        }
        // Without the lookup table the bound table holds addresses, not names.
        if lookup == 0 || bound == 0 {
            continue;
        }
        for i in 0..65536 {
            let thunk = read_u64(read, base + lookup + i * 8)?;
            if thunk == 0 {
                break;
            }
            if thunk & (1 << 63) != 0 {
                continue;
            }
            let mut got = vec![0; want.len()];
            if read(base + (thunk & 0x7FFF_FFFF) as usize + 2, &mut got) && got == want {
                return read_u64(read, base + bound + i * 8).map(|a| a as usize).filter(|&a| a != 0);
            }
        }
    }
    None
}

/// Where to ask for `len` bytes that a `rel32` at `site` reaches: granule starts just below
/// the image going down, then just above it going up, nearest first, `per_side` each way.
pub fn hints(image: Range<usize>, site: usize, len: usize, per_side: usize) -> impl Iterator<Item = usize> {
    let below = std::iter::successors(Some(image.start - image.start % GRANULE), |&at| at.checked_sub(GRANULE))
        .skip(1)
        .take_while(move |&at| at >= GRANULE && site - at < REACH)
        .take(per_side);
    let above = std::iter::successors(Some(image.end.next_multiple_of(GRANULE)), |&at| at.checked_add(GRANULE))
        .take_while(move |&at| at + len - site < REACH)
        .take(per_side);
    below.chain(above)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: usize = 0x1_4000_0000;

    fn put(img: &mut [u8], at: usize, bytes: &[u8]) {
        img[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// A PE32+ header and one import descriptor: by ordinal, VirtualFree, VirtualAlloc.
    fn image() -> Vec<u8> {
        let mut img = vec![0u8; 0x500];
        put(&mut img, 0x3C, &0x80u32.to_le_bytes());
        put(&mut img, 0x80, b"PE\0\0");
        put(&mut img, 0x98, &0x20Bu16.to_le_bytes());
        put(&mut img, 0x98 + 0x78, &0x200u32.to_le_bytes());
        put(&mut img, 0x200, &0x300u32.to_le_bytes());
        put(&mut img, 0x200 + 12, &0x3E0u32.to_le_bytes());
        put(&mut img, 0x200 + 16, &0x340u32.to_le_bytes());
        for (i, thunk) in [1u64 << 63 | 5, 0x400, 0x420].iter().enumerate() {
            put(&mut img, 0x300 + i * 8, &thunk.to_le_bytes());
            put(&mut img, 0x340 + i * 8, &(0x1111 * (i as u64 + 1)).to_le_bytes());
        }
        put(&mut img, 0x3E0, b"KERNEL32.dll\0");
        put(&mut img, 0x402, b"VirtualFree\0");
        put(&mut img, 0x422, b"VirtualAlloc\0");
        img
    }

    fn reader(img: &[u8]) -> impl Fn(usize, &mut [u8]) -> bool + '_ {
        move |at, out| {
            let Some(off) = at.checked_sub(BASE).filter(|o| o + out.len() <= img.len()) else {
                return false;
            };
            out.copy_from_slice(&img[off..off + out.len()]);
            true
        }
    }

    #[test]
    fn an_import_is_found_by_its_whole_name_in_the_bound_table() {
        let img = image();
        let read = reader(&img);
        let cases: [(&[u8], Option<usize>); 4] = [
            (b"VirtualAlloc", Some(0x3333)),
            (b"VirtualFree", Some(0x2222)),
            (b"Virtual", None),
            (b"VirtualAlloc2", None),
        ];
        for (name, want) in cases {
            assert_eq!(find_import(&read, BASE, name), want, "{}", String::from_utf8_lossy(name));
        }
    }

    #[test]
    fn an_image_that_is_not_pe32_plus_has_no_imports() {
        let cases: [(&str, usize, &[u8]); 3] = [
            ("no PE signature", 0x80, b"NE\0\0"),
            ("PE32", 0x98, &0x10Bu16.to_le_bytes()),
            ("no import directory", 0x98 + 0x78, &[0; 4]),
        ];
        for (name, at, bytes) in cases {
            let mut img = image();
            put(&mut img, at, bytes);
            assert_eq!(find_import(&reader(&img), BASE, b"VirtualAlloc"), None, "case {name}");
        }
    }

    #[test]
    fn hints_are_granules_outside_the_image_nearest_first_and_in_reach() {
        let image = 0x1_4000_0000..0x1_4B06_D000;
        let site = 0x1_4422_4457;
        let all: Vec<usize> = hints(image.clone(), site, 0x2000, usize::MAX).collect();
        assert_eq!(all[0], 0x1_3FFF_0000, "just below the image first");
        let first_above = all.iter().position(|&a| a > image.start).unwrap();
        assert_eq!(all[first_above], 0x1_4B07_0000, "then just above it");
        for &at in &all {
            assert_eq!(at % GRANULE, 0, "{at:#x} is a granule start");
            assert!(at + 0x2000 <= image.start || at >= image.end, "{at:#x} is outside the image");
            let distance = if at < site { site - at } else { at + 0x2000 - site };
            assert!(distance < 1 << 31, "{at:#x} is in rel32 reach");
        }
        assert!(all[..first_above].windows(2).all(|w| w[0] > w[1]), "below: going down");
        assert!(all[first_above..].windows(2).all(|w| w[0] < w[1]), "above: going up");
        assert_eq!(hints(image, site, 0x2000, 3).count(), 6, "per side");
    }

    #[test]
    fn hints_stop_at_the_bottom_of_the_address_space() {
        let low: Vec<usize> = hints(0x30_0000..0x40_0000, 0x30_1000, 0x2000, usize::MAX)
            .filter(|&a| a < 0x30_0000)
            .collect();
        assert_eq!(low.first(), Some(&0x2F_0000));
        assert_eq!(low.last(), Some(&GRANULE), "never page zero's granule");
    }
}
