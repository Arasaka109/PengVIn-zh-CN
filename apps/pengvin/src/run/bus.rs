//! How a graphics card reaches the CPU, read from sysfs: the window the CPU has onto the card's memory
//! (resizable BAR) and the PCIe lanes on the way. Neither keeps the title from starting; both cost frame rate.

use std::path::{Path, PathBuf};

use pengvin_gpu::um::CARD_REACH_MIN;

use super::driver::{AMD, Gpu};

/// A memory BAR in a device's `resource` file (`IORESOURCE_MEM`).
const MEM: u64 = 0x200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bus {
    pub vendor: u32,
    /// The CPU's largest window onto the card's memory, in bytes.
    pub window: u64,
    /// The card's memory: amdgpu's count, else the largest window the card can be given (its resizable BAR's top
    /// size, which every vendor's card lists). Unknown on a card with neither.
    pub memory: Option<u64>,
    /// Lanes on the narrowest link between the card and the CPU, the card's internal one aside.
    pub lanes: Option<u32>,
    /// The narrowest link that runs on fewer lanes than the device below it can use: `(lanes, its lanes)`.
    pub narrowed: Option<(u32, u32)>,
}

impl Bus {
    /// The card the title will run on: of the cards on a PCIe link, the one with the most memory. A discrete card
    /// with resizable BAR off still wins over integrated graphics, by the memory it lists rather than the window it has.
    pub fn of(gpus: &[Gpu]) -> Option<Self> {
        gpus.iter()
            .filter_map(|gpu| Self::read(&std::fs::canonicalize(&gpu.sysfs).ok()?, gpu.vendor))
            .max_by_key(|bus| bus.memory.unwrap_or(bus.window))
    }

    /// `device` is the card's directory under `/sys/devices`, so its parents are the bridges to the CPU.
    pub fn read(device: &Path, vendor: u32) -> Option<Self> {
        // From the card up to the root port; a host bridge (`pci0000:00`) ends the walk.
        let path: Vec<PathBuf> = device
            .ancestors()
            .take_while(|dir| dir.file_name().and_then(|name| name.to_str()).is_some_and(function))
            .map(Path::to_path_buf)
            .collect();
        // A card with no link of its own (graphics inside the processor) has nothing to read here.
        number::<u32>(&device.join("current_link_width"))?;
        // Below the root port, ports alternate: the root port and a switch's downstream ports face the card,
        // the card and a switch's upstream port face the CPU. Each end of a link shows that link, so only the
        // ends that face the CPU are read: the device's own lanes, not a wider slot's.
        let links: Vec<(u32, u32)> = path
            .iter()
            .rev()
            .skip(1)
            .step_by(2)
            .filter_map(|dir| {
                let lanes = number(&dir.join("current_link_width")).filter(|&lanes| lanes > 0)?;
                Some((lanes, number(&dir.join("max_link_width")).unwrap_or(lanes)))
            })
            .collect();
        // The card's own link, behind a switch on the card, can be one inside it (an Arc A380's reads x1): the
        // lanes shown are those of the links above it, unless it hangs off the root port alone.
        let shown = if links.len() > 1 { &links[..links.len() - 1] } else { &links[..] };
        Some(Self {
            vendor,
            window: window(device),
            memory: memory(device),
            lanes: shown.iter().map(|&(lanes, _)| lanes).min(),
            narrowed: links.into_iter().filter(|&(lanes, max)| lanes < max).min_by_key(|&(lanes, _)| lanes),
        })
    }

    /// Whether resizable BAR is on: the CPU reaches the runtime's least of the card's memory, or all of a card with
    /// less than that. Unknown when the window is short of the least and the card's memory is unknown.
    pub fn rebar(&self) -> Option<bool> {
        if self.window >= CARD_REACH_MIN {
            return Some(true);
        }
        Some(self.window >= self.memory?)
    }

    /// Whether a run on this card can fill the kernel's RAM side for it and lose the GPU: amdgpu's, when the title's
    /// memory stays in system RAM.
    pub fn runs_out(&self) -> bool {
        self.vendor == AMD && self.rebar() == Some(false)
    }
}

fn function(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 12 && bytes[4] == b':' && bytes[7] == b':' && bytes[10] == b'.'
}

fn number<T: std::str::FromStr>(path: &Path) -> Option<T> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// amdgpu's count of the card's memory, else the largest size any of its BARs can be resized to: in
/// `resourceN_resize`, bit n stands for 2^n MiB.
fn memory(device: &Path) -> Option<u64> {
    number(&device.join("mem_info_vram_total")).or_else(|| {
        (0..6)
            .filter_map(|bar| {
                let sizes = std::fs::read_to_string(device.join(format!("resource{bar}_resize"))).ok()?;
                let sizes = u64::from_str_radix(sizes.trim(), 16).ok().filter(|&sizes| sizes != 0)?;
                (1u64 << 20).checked_mul(1u64.checked_shl(63 - sizes.leading_zeros())?)
            })
            .max()
    })
}

/// The largest memory BAR among the six a device has; the lines after them are its ROM and its virtual functions.
fn window(device: &Path) -> u64 {
    let hex = |word: &str| u64::from_str_radix(word.trim_start_matches("0x"), 16).ok();
    std::fs::read_to_string(device.join("resource"))
        .unwrap_or_default()
        .lines()
        .take(6)
        .filter_map(|line| {
            let mut words = line.split_whitespace().map(hex);
            let (start, end, flags) = (words.next()??, words.next()??, words.next()??);
            (flags & MEM != 0 && end > start).then(|| end - start + 1)
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTEL: u32 = 0x8086;
    const NVIDIA: u32 = 0x10de;
    const GIB: u64 = 1 << 30;

    /// One PCI function in a fake `/sys/devices` tree: its address, and its link's lanes now and at most.
    struct Hop(&'static str, Option<(u32, u32)>);

    /// The chain from the root port down to the card, with the card's largest BAR.
    fn tree(root: &Path, hops: &[Hop], bar: u64) -> PathBuf {
        let mut dir = root.join("pci0000:00");
        for Hop(address, link) in hops {
            dir.push(address);
            std::fs::create_dir_all(&dir).unwrap();
            if let Some((lanes, max)) = link {
                std::fs::write(dir.join("current_link_width"), format!("{lanes}\n")).unwrap();
                std::fs::write(dir.join("max_link_width"), format!("{max}\n")).unwrap();
            }
        }
        // A 256 KiB register BAR, the frame buffer BAR, an I/O BAR and a ROM larger than either.
        let resource = format!(
            "0x00000000fcf00000 0x00000000fcf3ffff 0x0000000000040200\n\
             0x0000007800000000 0x{:016x} 0x000000000014220c\n\
             0x000000000000e000 0x000000000000e0ff 0x0000000000040101\n\
             0x0000000000000000 0x0000000000000000 0x0000000000000000\n\
             0x0000000000000000 0x0000000000000000 0x0000000000000000\n\
             0x0000000000000000 0x0000000000000000 0x0000000000000000\n\
             0x0000008000000000 0x0000009fffffffff 0x0000000000046200\n",
            0x78_0000_0000 + bar - 1
        );
        std::fs::write(dir.join("resource"), resource).unwrap();
        dir
    }

    #[test]
    fn a_link_is_narrow_only_where_the_card_side_could_use_more_lanes() {
        let x16 = Some((16, 16));
        // Radeons since RDNA 1 carry a switch: the GPU's own link is inside the card.
        let radeon = |root, upstream| vec![
            Hop("0000:00:01.1", root), Hop("0000:01:00.0", upstream), Hop("0000:02:00.0", x16), Hop("0000:03:00.0", x16),
        ];
        let cases = [
            ("a x16 card in a x16 slot", radeon(x16, x16), Some(16), None),
            ("a x16 card in a slot split to x8", radeon(Some((8, 16)), Some((8, 16))), Some(8), Some((8, 16))),
            ("a x8 card in a x16 slot", radeon(Some((8, 16)), Some((8, 8))), Some(8), None),
            (
                "a x16 card in a chipset slot of x4",
                vec![
                    Hop("0000:00:01.2", Some((4, 4))), Hop("0000:01:00.0", Some((4, 4))), Hop("0000:02:08.0", Some((4, 4))),
                    Hop("0000:03:00.0", Some((4, 16))), Hop("0000:04:00.0", x16), Hop("0000:05:00.0", x16),
                ],
                Some(4),
                Some((4, 16)),
            ),
            (
                "an Arc A380, a x8 card with a x1 link inside it, in a x16 slot",
                vec![Hop("0000:00:01.0", Some((8, 16))), Hop("0000:01:00.0", Some((8, 8))), Hop("0000:02:01.0", Some((1, 1))), Hop("0000:03:00.0", Some((1, 1)))],
                Some(8),
                None,
            ),
            ("a card on the root port, no switch", vec![Hop("0000:00:01.1", x16), Hop("0000:01:00.0", Some((8, 16)))], Some(8), Some((8, 16))),
        ];
        for (case, hops, lanes, narrowed) in cases {
            let root = tempfile::tempdir().unwrap();
            let bus = Bus::read(&tree(root.path(), &hops, 16 * GIB), AMD).expect(case);
            assert_eq!((bus.lanes, bus.narrowed), (lanes, narrowed), "{case}");
        }
    }

    #[test]
    fn graphics_inside_the_processor_have_no_bus_to_judge() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(Bus::read(&tree(root.path(), &[Hop("0000:00:02.0", None)], 256 << 20), INTEL), None);
    }

    /// What sysfs says of the card's memory: amdgpu's count, or the BAR sizes it can be resized to.
    enum Memory {
        Amdgpu(u64),
        Resizable(u64),
        Unknown,
    }

    fn card(hops: &[Hop], bar: u64, memory: Memory) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let device = tree(root.path(), hops, bar);
        match memory {
            Memory::Amdgpu(total) => std::fs::write(device.join("mem_info_vram_total"), format!("{total}\n")).unwrap(),
            // Every size from 256 MiB up to the card's own, as the RX 9070 XT lists them (0x7f00 for 16 GiB).
            Memory::Resizable(top) => {
                let sizes = (8..=(top >> 20).ilog2()).fold(0u64, |sizes, bit| sizes | 1 << bit);
                std::fs::write(device.join("resource2_resize"), format!("{sizes:016x}\n")).unwrap();
            }
            Memory::Unknown => {}
        }
        (root, device)
    }

    const SLOT: [Hop; 2] = [Hop("0000:00:01.1", Some((16, 16))), Hop("0000:01:00.0", Some((16, 16)))];

    #[test]
    fn resizable_bar_is_on_when_the_cpu_reaches_4_gib_or_all_of_a_smaller_card() {
        let cases = [
            ("a 16 GB card at 256 MB", 256 << 20, Memory::Resizable(16 * GIB), Some(false)),
            ("a 16 GB card at 16 GB", 16 * GIB, Memory::Resizable(16 * GIB), Some(true)),
            ("a 16 GB card at the runtime's least", 4 * GIB, Memory::Resizable(16 * GIB), Some(true)),
            ("a 2 GB card at 2 GB", 2 * GIB, Memory::Resizable(2 * GIB), Some(true)),
            ("a 2 GB card at 256 MB", 256 << 20, Memory::Resizable(2 * GIB), Some(false)),
            ("amdgpu's 12 GB card at 256 MB", 256 << 20, Memory::Amdgpu(12272 << 20), Some(false)),
            ("amdgpu's 4 GB card, all reached", 4 * GIB, Memory::Amdgpu(4080 << 20), Some(true)),
            ("no word on the card's memory, 256 MB", 256 << 20, Memory::Unknown, None),
            ("no word on the card's memory, 8 GB", 8 * GIB, Memory::Unknown, Some(true)),
        ];
        for (case, bar, memory, on) in cases {
            let (_root, device) = card(&SLOT, bar, memory);
            let bus = Bus::read(&device, NVIDIA).unwrap();
            // The window is the frame buffer BAR, not the ROM line below the six BARs, larger than it.
            assert_eq!((bus.window, bus.rebar()), (bar, on), "{case}");
        }
    }

    #[test]
    fn only_amdgpu_runs_out_of_memory_with_resizable_bar_off() {
        let (_root, device) = card(&SLOT, 256 << 20, Memory::Resizable(16 * GIB));
        assert!(Bus::read(&device, AMD).unwrap().runs_out());
        assert!(!Bus::read(&device, NVIDIA).unwrap().runs_out());
        let (_root, device) = card(&SLOT, 16 * GIB, Memory::Resizable(16 * GIB));
        assert!(!Bus::read(&device, AMD).unwrap().runs_out());
    }

    #[test]
    fn the_title_runs_on_the_discrete_card_even_when_its_window_is_smaller_than_the_integrated_one() {
        let gpu = |sysfs: &Path, vendor| Gpu {
            sysfs: sysfs.to_path_buf(),
            vendor,
            device: String::new(),
            revision: String::new(),
            boot: vendor == AMD,
            memory: 0,
        };
        // A Ryzen processor's graphics behind its own internal link, all of its 512 MB carve-out reached.
        let (_apu_root, apu) = card(&[Hop("0000:00:08.1", Some((16, 16))), Hop("0000:05:00.0", Some((16, 16)))], 512 << 20, Memory::Amdgpu(512 << 20));
        let (_nv_root, nv) = card(&SLOT, 256 << 20, Memory::Resizable(16 * GIB));
        let bus = Bus::of(&[gpu(&apu, AMD), gpu(&nv, NVIDIA)]).unwrap();
        assert_eq!((bus.vendor, bus.rebar()), (NVIDIA, Some(false)));
    }
}
