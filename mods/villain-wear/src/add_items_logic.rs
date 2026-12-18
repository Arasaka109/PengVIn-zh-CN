//! Add items, the pure part (findings/DN-adding-items.md, build notes findings/DP-add-items-build.md). Config, the
//! file values of the records involved (packs.rpf metaped, PSIN section 2), the record / element / table header
//! decoders, the checks of live memory against the file, the twin plans, the readback checks and the card ->
//! variation rule. No I/O here: `dll/src/add_items.rs` is the title side. Host-tested by dll/probe-pure.
//!
//! Owner target (12-11): ONE card per hairstyle for either body. An fr1 item gets an mr1 "twin" (and an mr1 item an
//! fr1 one, fur pieces later), and the dress paths pick it by the target's body (`apply_twins`): Lucia keeps the
//! item's own default, Jason / male models get the twin. First proof: Beachy Waves 935c3e48 (fr1) gains an mr1
//! variation (var `VAR_MR1`) that is a copy of the live default element of 840d4b5a "Long Wavy Ear Tuck"
//! (hairlob_mr1_032, an existing mr1 hair drawable).
//! - `Method::Element` (preferred, for a record that owns no elements, as Beachy): the title allocates one element
//!   (0x4D9C140) and copy-constructs it from our source (0x14544A0E0), then the record's cap / count / array pointer
//!   are set (pointer first, count last). Variation lookups walk the parent chain per var (0x3E47940), so the default
//!   and the hat var still resolve through Beachy's base 7ad2ae8e.
//! - `Method::ChildItem` (fallback, for a record with its own elements): a new hidden child item, id in our range,
//!   parent = the item, through the title's Reserve 0x26A9E0 + Add 0x3E4A090; the card stays one, the dress layer
//!   swaps the id for that body.
//!
//! In-memory element layout (0xb8 bytes), PROVEN by disassembly 12-11 (copy constructor 0x14544A0E0 and 0x140A02000):
//! +0x00 u32 var (8 bytes copied raw), +0x08 a 0x38-byte block whose first 0x20 bytes are 4 x u64 (drawable murmur,
//! colour texture, normal texture, h4c: INFERRED from the file order; the dump compares them with the file values),
//! +0x28 u8 (file +0x54, 01), +0x30 list; +0x40 u32; +0x48/+0x4c/+0x50 list; +0x58 u8; +0x60 list of 0x24-byte items
//! (u16 count +0x68); +0x70 u8; +0x78 list; +0x88 u8; +0x90 list (u16 count +0x98); +0xa0 u8; +0xa8 list. Every list
//! is deep-copied by the title's copy constructors, so a source that points at the donor's own lists is only read.
//! File layout (tools/meshrender/gamedata.py): the same var at file +0x2c, drawable at +0x34 (the file is packed;
//! the pointers after +0x28 do not map 1:1, the loader converts).

use crate::probe_logic::config_value;

pub const KEY: &str = "add_items";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    /// Read-only: log the live records and elements and compare them with the file.
    Dump,
    /// The dump, then (only if every check passes) the one add.
    On,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Dump => "dump",
            Mode::On => "on",
        }
    }
}

/// `add_items = off|dump|on` (default off; anything else is off, with a warning).
pub fn parse_mode(cfg_text: &str) -> (Mode, Option<String>) {
    match config_value(cfg_text, KEY).map(|v| v.to_ascii_lowercase()) {
        None => (Mode::Off, None),
        Some(v) => match v.as_str() {
            "off" | "" => (Mode::Off, None),
            "dump" => (Mode::Dump, None),
            "on" => (Mode::On, None),
            _ => (Mode::Off, Some(format!("{KEY} = {v}: not off|dump|on; off"))),
        },
    }
}

// ------------------------------------------------------------------------------------------------ ids and data

/// Our added ids: 0xFFFB0001..=0xFFFB00FF. Checked 12-11: no aligned u32 of the whole metaped PSIN
/// (~/.cache/vw-render/metaped.bin, 9.3 MB) lies in 0xFFFB0000..=0xFFFB00FF (the only aligned 0xFFFBxxxx values are
/// 0xFFFB75BB and 0xFFFBBFDB, outside it), none of the 17,676 ids in catalog-*.tsv / villain-wear-*.tsv either. Live,
/// the title's own lookup must also answer "absent" before the add (pack tables merged at load included).
pub const ADDED_FIRST: u32 = 0xFFFB_0001;
pub const ADDED_LAST: u32 = 0xFFFB_00FF;
/// The first child id (the fallback of the first twin).
pub const NEW_ID: u32 = 0xFFFB_0001;

pub fn is_added(id: u32) -> bool {
    (ADDED_FIRST..=ADDED_LAST).contains(&id)
}

pub const BEACHY: u32 = 0x935c_3e48;
pub const BEACHY_PARENT: u32 = 0x7ad2_ae8e;
/// 840d4b5a "Long Wavy Ear Tuck" / "Long Hairstyle #32", hairlob_mr1_032.
pub const DONOR: u32 = 0x840d_4b5a;
/// 8f8bf2f1 "Work Gloves #07": the shipping record that mixes fr1 and mr1 elements.
pub const MIXED: u32 = 0x8f8b_f2f1;
pub const DEFAULT_VAR: u32 = 0x44E2_1C90;
/// The hat-hair var (hidden poly).
pub const HAT_VAR: u32 = 0x612d_31ea;
/// Items type: every human item sits in type 0 (DN s1.4, PROVEN live).
pub const ITEM_TYPE: u8 = 0;
/// The title reserves type 0 to 35,000 records at init (0x0FB65A0); never past it.
pub const TYPE0_RESERVE: u32 = 35_000;

pub const REC: usize = 0x58;
pub const ELEM: usize = 0xb8;
/// Most elements read per record.
pub const MAX_ELEMS: u32 = 16;
pub const TABLE: usize = 0x30;

/// Game routines (RVAs in game_scarlett_master.exe 1.0.2.1, first 16 bytes from the exe 12-11).
pub const RVA_RESERVE: usize = 0x0026_A9E0; // (u8 type, u64 n): takes lock 0x1498D4618, grows only when cap - count < n
pub const BYTES_RESERVE: [u8; 16] = [0x56, 0x53, 0x48, 0x83, 0xec, 0x28, 0x89, 0xcb, 0x48, 0x8d, 0x0d, 0x29, 0x9c, 0x66, 0x09, 0x48];
pub const RVA_ADD: usize = 0x03E4_A090; // (u8 type, const record*): takes the lock, index insert + deep copy, no capacity check
pub const BYTES_ADD: [u8; 16] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x68];
pub const RVA_LOOKUP: usize = 0x0006_5FB0; // (u8 type, u32 item) -> record* or 0
pub const BYTES_LOOKUP: [u8; 16] = [0x0f, 0xb6, 0xc1, 0x48, 0x8d, 0x0c, 0x40, 0xc1, 0xe1, 0x04, 0x48, 0x03, 0x0d, 0xff, 0x06, 0xaf];
pub const RVA_HAS_VAR: usize = 0x03E4_7940; // (u8 type, u32 item, u32 var) -> bool, per-var parent walk
pub const BYTES_HAS_VAR: [u8; 16] = [0x56, 0x53, 0x48, 0x83, 0xec, 0x28, 0x44, 0x89, 0xc6, 0x89, 0xcb, 0xe8, 0x60, 0xe6, 0x21, 0xfc];
pub const RVA_ALLOC: usize = 0x04D9_C140; // (u32 align, u64 size) -> memory of the title's allocator
pub const BYTES_ALLOC: [u8; 16] = [0x48, 0x89, 0xc8, 0x48, 0x89, 0xd1, 0x48, 0x89, 0xc2, 0xe9, 0x12, 0x00, 0x00, 0x00, 0xcc, 0xcc];
pub const RVA_ELEM_COPY: usize = 0x0544_A0E0; // (dst element*, const src element*): the element copy constructor
pub const BYTES_ELEM_COPY: [u8; 16] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x02];
/// The item tables' lock (Reserve and Add take it themselves; we take it only around our own reads).
pub const RVA_ITEM_LOCK: usize = 0x098D_4618;

/// An element's file values (var, then the 4 u64 after it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileElem {
    pub var: u32,
    pub drawable: u64,
    pub colour: u64,
    pub normal: u64,
    pub h4c: u64,
}

const fn nib(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("bad hex"),
    }
}

const fn hex58(s: &str) -> [u8; REC] {
    let b = s.as_bytes();
    assert!(b.len() == REC * 2);
    let mut out = [0u8; REC];
    let mut i = 0;
    while i < REC {
        out[i] = nib(b[2 * i]) << 4 | nib(b[2 * i + 1]);
        i += 1;
    }
    out
}

// Generated 12-11 from ~/.cache/vw-render/metaped.bin (= packs.rpf 143652..143801), scratch dp/gen.py.
/// packs.rpf metaped record 935c3e48 (file bytes, pointers still file-encoded).
pub const FILE_REC_BEACHY: [u8; REC] = hex58("483e5c938eaed27a00000000000000000000000000000000ae034b8600000000ffffff000000000001000000000000001300001ae20000000400040000000000010000000000000000000000000000000000000000000000");
pub const FILE_ELEMS_BEACHY: &[FileElem] = &[];
/// packs.rpf metaped record 7ad2ae8e.
pub const FILE_REC_BEACHY_PARENT: [u8; REC] = hex58("8eaed27a0000000006000000060000000c0080546a000000ae034b86e0d8c8a7000000000000000001000000000000001300805a3d0000000b000b0000000000010000000000000000000000000000000000000000000000");
pub const FILE_ELEMS_BEACHY_PARENT: &[FileElem] = &[
    FileElem { var: 0x44e21c90, drawable: 0xeddbdd0766d3476c, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0x93be327e, drawable: 0xf3ecffb3de5546ee, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0xc9da2588, drawable: 0x01e9fb6336ef3a76, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0x66f5bfbb, drawable: 0xce67da79ec312bd1, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0x54685207, drawable: 0x4d1f941085b0aa10, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0x612d31ea, drawable: 0x1a49a1c5bb7da0a2, colour: 0x1e29578a23d839f3, normal: 0x700be8f29f49a005, h4c: 0x62af335189c5eebe },
];
/// packs.rpf metaped record 840d4b5a.
pub const FILE_REC_DONOR: [u8; REC] = hex58("5a4b0d840000000004000000040000000d0000bc0e000000ae034b86e0d8c8a700000000000000000100000000000000140000241e0000000b000b0000000000010000000000000000000000000000000000000000000000");
pub const FILE_ELEMS_DONOR: &[FileElem] = &[
    FileElem { var: 0x44e21c90, drawable: 0x9dfba726ad2e662d, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0x93be327e, drawable: 0x9dfba726ad2e662d, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0xc9da2588, drawable: 0x870e5d8acdafe5b2, colour: 0x1ae2616f99a5e7ae, normal: 0x5da763a8ba02520c, h4c: 0x8934e8dd01485b01 },
    FileElem { var: 0x612d31ea, drawable: 0x1a49a1c5bb7da0a2, colour: 0x1e29578a23d839f3, normal: 0x700be8f29f49a005, h4c: 0x62af335189c5eebe },
];
/// packs.rpf metaped record 8f8bf2f1.
pub const FILE_REC_MIXED: [u8; REC] = hex58("f1f28b8f0000000006000000060000000e0000d7eb0000003200beea00000000ffffff00000000000100000000000000150080aace0000000500050000000000010000000000000000000000000000000000000000000000");
pub const FILE_ELEMS_MIXED: &[FileElem] = &[
    FileElem { var: 0x44e21c90, drawable: 0xc44f77bc538205db, colour: 0xd2288f458ac8c7e2, normal: 0x13b3a5b916ac7f30, h4c: 0x8dc90d4805245ed9 },
    FileElem { var: 0x4c281f72, drawable: 0x8c4d93fa8ec74fba, colour: 0xd2288f458ac8c7e2, normal: 0x13b3a5b916ac7f30, h4c: 0x8dc90d4805245ed9 },
    FileElem { var: 0x6fa34840, drawable: 0x8c4d93fa8ec74fba, colour: 0xd2288f458ac8c7e2, normal: 0x13b3a5b916ac7f30, h4c: 0x8dc90d4805245ed9 },
    FileElem { var: 0x502846ff, drawable: 0x8c4d93fa8ec74fba, colour: 0xd2288f458ac8c7e2, normal: 0x13b3a5b916ac7f30, h4c: 0x8dc90d4805245ed9 },
    FileElem { var: 0xb8ccc339, drawable: 0x8c4d93fa8ec74fba, colour: 0xd2288f458ac8c7e2, normal: 0x13b3a5b916ac7f30, h4c: 0x8dc90d4805245ed9 },
    FileElem { var: 0x844b8c92, drawable: 0x8c4d93fa8ec74fba, colour: 0xd2288f458ac8c7e2, normal: 0x13b3a5b916ac7f30, h4c: 0x8dc90d4805245ed9 },
];

/// The records the dump reads, with their file bytes and elements.
pub const DUMPED: [(u32, &str, &[u8; REC], &[FileElem]); 4] = [
    (BEACHY, "beachy", &FILE_REC_BEACHY, FILE_ELEMS_BEACHY),
    (BEACHY_PARENT, "beachy_parent", &FILE_REC_BEACHY_PARENT, FILE_ELEMS_BEACHY_PARENT),
    (DONOR, "donor_mr1", &FILE_REC_DONOR, FILE_ELEMS_DONOR),
    (MIXED, "mixed_rig", &FILE_REC_MIXED, FILE_ELEMS_MIXED),
];

// ------------------------------------------------------------------------------------------------ decoders

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The 0x58-byte item record (DN s1.1; the second list at +0x48 from the copy constructor 0x5449DE0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rec {
    pub key: u32,
    pub parent: u32,
    pub cap: u32,
    pub count: u32,
    pub elems: u64,
    pub category: u32,
    pub palette: u32,
    pub tint: u32,
    pub material: u32,
    pub b28: u8,
    pub tags: u64,
    pub tag_count: u16,
    pub b40: u8,
    pub tags2: u64,
    pub tag2_count: u16,
}

impl Rec {
    pub fn parse(b: &[u8]) -> Option<Rec> {
        if b.len() < REC {
            return None;
        }
        Some(Rec {
            key: u32_at(b, 0),
            parent: u32_at(b, 4),
            cap: u32_at(b, 8),
            count: u32_at(b, 0xc),
            elems: u64_at(b, 0x10),
            category: u32_at(b, 0x18),
            palette: u32_at(b, 0x1c),
            tint: u32_at(b, 0x20),
            material: u32_at(b, 0x24),
            b28: b[0x28],
            tags: u64_at(b, 0x30),
            tag_count: u16_at(b, 0x38),
            b40: b[0x40],
            tags2: u64_at(b, 0x48),
            tag2_count: u16_at(b, 0x50),
        })
    }

    /// One log value with every decoded field.
    pub fn decoded(&self) -> String {
        format!(
            "key={:08x} parent={:08x} cap={} count={} elems={:#x} cat={:08x} palette={:08x} tint={} mat={:08x} b28={:02x} tags={:#x} tagn={} b40={:02x} tags2={:#x} tag2n={}",
            self.key,
            self.parent,
            self.cap,
            self.count,
            self.elems,
            self.category,
            self.palette,
            hex(&self.tint.to_le_bytes()),
            self.material,
            self.b28,
            self.tags,
            self.tag_count,
            self.b40,
            self.tags2,
            self.tag2_count
        )
    }
}

/// One in-memory element's leading fields (layout in the module doc).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Elem {
    pub var: u32,
    pub drawable: u64,
    pub colour: u64,
    pub normal: u64,
    pub h4c: u64,
    pub b28: u8,
}

impl Elem {
    pub fn parse(b: &[u8]) -> Option<Elem> {
        if b.len() < 0x30 {
            return None;
        }
        Some(Elem { var: u32_at(b, 0), drawable: u64_at(b, 8), colour: u64_at(b, 0x10), normal: u64_at(b, 0x18), h4c: u64_at(b, 0x20), b28: b[0x28] })
    }

    pub fn decoded(&self) -> String {
        format!("var={:08x} drawable={:016x} colour={:016x} normal={:016x} h4c={:016x} b28={:02x}", self.var, self.drawable, self.colour, self.normal, self.h4c, self.b28)
    }

    fn file(&self) -> FileElem {
        FileElem { var: self.var, drawable: self.drawable, colour: self.colour, normal: self.normal, h4c: self.h4c }
    }
}

/// A type table object (DN s1.4): `[0xAB566C0] + type*0x30`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableHdr {
    pub cap: u32,
    pub count: u32,
    pub records: u64,
    pub groups: u32,
    pub used: u32,
    pub index: u64,
    pub built: u8,
}

impl TableHdr {
    pub fn parse(b: &[u8]) -> Option<TableHdr> {
        if b.len() < TABLE {
            return None;
        }
        Some(TableHdr { cap: u32_at(b, 8), count: u32_at(b, 0xc), records: u64_at(b, 0x10), groups: u32_at(b, 0x18), used: u32_at(b, 0x1c), index: u64_at(b, 0x20), built: b[0x28] })
    }

    /// The `used` value at which the next insert regrows the index (Add 0x3E4A17A: `groups*0x570/100`).
    pub fn rehash_at(&self) -> u32 {
        ((u64::from(self.groups) * 0x570) / 100) as u32
    }

    /// Room for one more record with no move of the record vector and no index rebuild.
    pub fn room_for_one(&self) -> Result<(), &'static str> {
        if self.built != 1 {
            return Err("table_not_built");
        }
        if self.count >= self.cap {
            return Err("no_free_capacity");
        }
        if self.count + 1 > TYPE0_RESERVE || self.cap > TYPE0_RESERVE {
            return Err("past_the_35000_reserve");
        }
        if self.groups == 0 || !self.groups.is_power_of_two() {
            return Err("index_groups_implausible");
        }
        if self.used >= self.rehash_at() {
            return Err("index_would_rehash");
        }
        Ok(())
    }

    pub fn decoded(&self) -> String {
        format!("cap={} count={} free={} records={:#x} groups={} used={} rehash_at={} index={:#x} built={}", self.cap, self.count, self.cap.saturating_sub(self.count), self.records, self.groups, self.used, self.rehash_at(), self.index, self.built)
    }
}

// ------------------------------------------------------------------------------------------------ checks

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub what: String,
    pub live: u64,
    pub file: u64,
}

impl Check {
    pub fn ok(&self) -> bool {
        self.live == self.file
    }
}

fn ck(out: &mut Vec<Check>, what: String, live: u64, file: u64) {
    out.push(Check { what, live, file });
}

/// The live record's plain fields against the file (pointers are not comparable and are left out). The in-memory
/// capacity is the count (copy constructor), as on disk.
pub fn check_record(live: &Rec, file: &[u8; REC]) -> Vec<Check> {
    let f = Rec::parse(file).expect("file record");
    let mut v = Vec::new();
    ck(&mut v, "key".into(), live.key.into(), f.key.into());
    ck(&mut v, "parent".into(), live.parent.into(), f.parent.into());
    ck(&mut v, "count".into(), live.count.into(), f.count.into());
    ck(&mut v, "category".into(), live.category.into(), f.category.into());
    ck(&mut v, "palette".into(), live.palette.into(), f.palette.into());
    ck(&mut v, "tint".into(), live.tint.into(), f.tint.into());
    ck(&mut v, "material".into(), live.material.into(), f.material.into());
    ck(&mut v, "tag_count".into(), live.tag_count.into(), f.tag_count.into());
    v
}

/// Each live element against the file element of the same index (var, drawable, textures, h4c).
pub fn check_elements(live: &[Elem], file: &[FileElem]) -> Vec<Check> {
    let mut v = Vec::new();
    ck(&mut v, "elem_count".into(), live.len() as u64, file.len() as u64);
    for (i, (l, f)) in live.iter().zip(file).enumerate() {
        let l = l.file();
        ck(&mut v, format!("e{i}.var"), l.var.into(), f.var.into());
        ck(&mut v, format!("e{i}.drawable"), l.drawable, f.drawable);
        ck(&mut v, format!("e{i}.colour"), l.colour, f.colour);
        ck(&mut v, format!("e{i}.normal"), l.normal, f.normal);
        ck(&mut v, format!("e{i}.h4c"), l.h4c, f.h4c);
    }
    v
}

/// What the dump found for one record.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub rec: Option<Rec>,
    pub raw: Option<[u8; REC]>,
    pub elems: Vec<Elem>,
    pub raw_elems: Vec<[u8; ELEM]>,
    pub checks: Vec<Check>,
}

impl Seen {
    pub fn all_ok(&self) -> bool {
        self.rec.is_some() && self.checks.iter().all(Check::ok)
    }
}

/// The element layout is verified when the three records with elements matched the file field by field (var at
/// +0, drawable at +0x08: Beachy's base, the donor and the mixed-rig record), and Beachy itself matched.
pub fn layout_verified(seen: &[(u32, &Seen)]) -> Result<(), String> {
    for (id, s) in seen {
        if s.rec.is_none() {
            return Err(format!("record_{id:08x}_not_found"));
        }
        // palette and tint are colour, not layout: the title sets them at load from the colourway book (owner 12-12
        // run: Beachy live palette 0xa7c8d8e0 / tint 0 against the file's 0 / 0xffffff, every layout field matched)
        if let Some(c) = s.checks.iter().find(|c| !c.ok() && c.what != "palette" && c.what != "tint") {
            return Err(format!("record_{id:08x}_{}_differs", c.what));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------ twins

/// The body rig a twin is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rig {
    /// Male bodies (Jason, male models).
    Mr1,
    /// Female bodies (Lucia, female models).
    Fr1,
}

impl Rig {
    /// The variation hash an added element gets: unique per rig, in our range (never a game var: checked live with
    /// 0x3E47940 before the write, and against the file elements here).
    pub fn var(self) -> u32 {
        match self {
            Rig::Mr1 => VAR_MR1,
            Rig::Fr1 => VAR_FR1,
        }
    }
    pub fn of_body(body: cac_core::Gender) -> Option<Rig> {
        match body {
            cac_core::Gender::Male => Some(Rig::Mr1),
            cac_core::Gender::Female => Some(Rig::Fr1),
            cac_core::Gender::Any => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Rig::Mr1 => "mr1",
            Rig::Fr1 => "fr1",
        }
    }
}

pub const VAR_MR1: u32 = 0xFFFB_1001;
pub const VAR_FR1: u32 = 0xFFFB_1002;

/// One twin to add: item `item` gets a `rig` version made from `donor`'s element `donor_var` (its drawable).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TwinSpec {
    pub item: u32,
    pub donor: u32,
    pub donor_var: u32,
    pub rig: Rig,
}

/// The first proof: Beachy Waves (fr1) gets an mr1 variation with 840d4b5a's default drawable.
pub const DEFAULT_TWINS: [TwinSpec; 1] = [TwinSpec { item: BEACHY, donor: DONOR, donor_var: DEFAULT_VAR, rig: Rig::Mr1 }];
/// More twins beside the DLL (optional): `item<TAB>donor<TAB>mr1|fr1[<TAB>donor_var]`, hex ids, `#` comments.
pub const TWINS_FILE: &str = "villain-wear-twins.tsv";
pub const MAX_TWINS: usize = 32;

/// `DEFAULT_TWINS` plus the file's rows (an item listed twice for one rig: the first wins). Returns warnings.
pub fn parse_twins(text: &str) -> (Vec<TwinSpec>, Vec<String>) {
    let mut out: Vec<TwinSpec> = DEFAULT_TWINS.to_vec();
    let mut warn = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        let hexu = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok();
        let rig = match f.get(2).map(|s| s.to_ascii_lowercase()) {
            Some(r) if r == "mr1" => Some(Rig::Mr1),
            Some(r) if r == "fr1" => Some(Rig::Fr1),
            _ => None,
        };
        let spec = match (f.first().and_then(|s| hexu(s)), f.get(1).and_then(|s| hexu(s)), rig) {
            (Some(item), Some(donor), Some(rig)) if item != 0 && donor != 0 && item != donor => {
                let donor_var = f.get(3).and_then(|s| hexu(s)).unwrap_or(DEFAULT_VAR);
                TwinSpec { item, donor, donor_var, rig }
            }
            _ => {
                warn.push(format!("line {}: not `item donor mr1|fr1 [donor_var]`", n + 1));
                continue;
            }
        };
        if out.iter().any(|t| t.item == spec.item && t.rig == spec.rig) {
            continue;
        }
        if out.len() >= MAX_TWINS {
            warn.push(format!("more than {MAX_TWINS} twins; the rest are left out"));
            break;
        }
        out.push(spec);
    }
    (out, warn)
}

/// How a twin goes into the title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Preferred: the item's own record gains one element (var = the rig's var). Only for a record that owns no
    /// elements (a child inheriting them, as Beachy 935c3e48): three fields written, no array moved.
    Element,
    /// Fallback: a new hidden child item (id in our range, parent = the item) owning the element with the default
    /// var; the card stays one, the dress layer swaps the item id for that body.
    ChildItem(u32),
}

/// Element when the item's live record owns no elements; else a child id (ADDED_FIRST + index).
pub fn method_for(target: &Rec, index: usize) -> Method {
    if target.count == 0 && target.cap == 0 && target.elems == 0 {
        Method::Element
    } else {
        Method::ChildItem(ADDED_FIRST + index as u32)
    }
}

/// The source element: the donor's live element `donor_var`, byte for byte, its var set to `var` (its lists are
/// deep-copied by the title's element copy constructor, so they are only read). `want_drawable`: the file value when
/// known (the proof donor), checked.
pub fn build_element(donor_elems: &[[u8; ELEM]], donor_var: u32, var: u32, want_drawable: Option<u64>) -> Result<[u8; ELEM], &'static str> {
    let e = donor_elems.iter().find(|b| u32_at(&b[..], 0) == donor_var).ok_or("donor_has_no_such_element")?;
    let p = Elem::parse(e).ok_or("donor_element_short")?;
    if want_drawable.is_some_and(|d| d != p.drawable) {
        return Err("donor_drawable_differs_from_file");
    }
    if p.drawable == 0 {
        return Err("donor_element_has_no_drawable");
    }
    let mut out = *e;
    out[0..4].copy_from_slice(&var.to_le_bytes());
    Ok(out)
}

/// The file's drawable for (donor, var) when the donor is one of the dumped records.
pub fn file_drawable(donor: u32, var: u32) -> Option<u64> {
    DUMPED.iter().find(|d| d.0 == donor).and_then(|d| d.3.iter().find(|e| e.var == var)).map(|e| e.drawable)
}

/// The element method's precondition on the live record: no own elements, and the rig var not already in the
/// item's chain (`has_var` = the title's 0x3E47940 answer).
pub fn element_write_ok(target: &Rec, var_in_chain: bool) -> Result<(), &'static str> {
    if target.count != 0 || target.cap != 0 || target.elems != 0 {
        return Err("record_owns_elements");
    }
    if var_in_chain {
        return Err("rig_var_already_in_chain");
    }
    Ok(())
}

/// The readback after the element write: one element, ours.
pub fn verify_element_write(rec: &Rec, elem: Option<&Elem>, var: u32, drawable: u64, ptr: u64) -> Result<(), &'static str> {
    if (rec.cap, rec.count, rec.elems) != (1, 1, ptr) {
        return Err("record_fields_differ");
    }
    let e = elem.ok_or("element_unreadable")?;
    if e.var != var || e.drawable != drawable {
        return Err("element_differs");
    }
    Ok(())
}

/// The fallback child record: the item's live record with key `id`, parent = the item, one element at `elems`
/// (category, palette, tint, material, flags and both tag lists stay the item's; the title deep-copies them).
pub fn build_child_record(target_live: &[u8; REC], id: u32, elems: u64) -> Result<[u8; REC], &'static str> {
    let r = Rec::parse(target_live).ok_or("target_short")?;
    if !is_added(id) && !is_skin_child(id) {
        return Err("id_not_in_our_range");
    }
    if r.key == 0 {
        return Err("target_key_zero");
    }
    if elems == 0 {
        return Err("no_element_buffer");
    }
    let mut out = *target_live;
    out[0..4].copy_from_slice(&id.to_le_bytes());
    out[4..8].copy_from_slice(&r.key.to_le_bytes());
    out[8..12].copy_from_slice(&1u32.to_le_bytes());
    out[0xc..0x10].copy_from_slice(&1u32.to_le_bytes());
    out[0x10..0x18].copy_from_slice(&elems.to_le_bytes());
    Ok(out)
}

/// What the id lookups said before a child add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdState {
    Free,
    /// Present with our shape (key, parent = the item, one element with the default var): added before (a DLL reload
    /// in the same game session).
    Ours,
    Foreign,
}

pub fn id_state(found: Option<(&Rec, Option<&Elem>)>, id: u32, item: u32, drawable: u64) -> IdState {
    match found {
        None => IdState::Free,
        Some((r, e)) => {
            if r.key == id && r.parent == item && r.count == 1 && e.is_some_and(|e| e.var == DEFAULT_VAR && e.drawable == drawable) {
                IdState::Ours
            } else {
                IdState::Foreign
            }
        }
    }
}

/// The readback after a child Add.
pub fn verify_child(rec: &Rec, elem: Option<&Elem>, src: &[u8; REC], drawable: u64) -> Result<(), &'static str> {
    let s = Rec::parse(src).ok_or("source_short")?;
    if rec.key != s.key {
        return Err("key_differs");
    }
    if rec.parent != s.parent {
        return Err("parent_differs");
    }
    if rec.count != 1 {
        return Err("count_differs");
    }
    if (rec.category, rec.palette, rec.tint, rec.material, rec.tag_count) != (s.category, s.palette, s.tint, s.material, s.tag_count) {
        return Err("fields_differ_from_source");
    }
    if rec.elems == s.elems {
        return Err("element_array_not_copied");
    }
    let e = elem.ok_or("element_unreadable")?;
    if e.var != DEFAULT_VAR || e.drawable != drawable {
        return Err("element_differs");
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------ card -> variation

/// A twin that is live in the title this session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveTwin {
    pub item: u32,
    pub rig: Rig,
    pub method: Method,
}

/// The live twins (written by add_items on the script thread, read by the dress paths).
pub static LIVE_TWINS: std::sync::RwLock<Vec<LiveTwin>> = std::sync::RwLock::new(Vec::new());

/// Parents walked above a pair's item (colourways are children of a base; Beachy is a child of 7ad2ae8e).
pub const MAX_CHAIN: usize = 6;

/// The live twin covering `item` for `rig`: on the item itself, else on an ancestor (`parent_of`, the record's +0x04;
/// 0 / None ends the chain). An element twin on a record is inherited by every child that owns no element for that
/// var (the title's per-var parent walk, 0x3E47940), so one twin on a base carries all its colourways.
pub fn twin_for(item: u32, rig: Rig, live: &[LiveTwin], parent_of: &dyn Fn(u32) -> Option<u32>) -> Option<LiveTwin> {
    let mut k = item;
    for depth in 0..=MAX_CHAIN {
        if let Some(t) = live.iter().find(|t| t.item == k && t.rig == rig) {
            // a child-item fallback stands for that one item only (it owns the element, not the base)
            if depth == 0 || t.method == Method::Element {
                return Some(*t);
            }
            return None;
        }
        match parent_of(k) {
            Some(p) if p != 0 && p != k => k = p,
            _ => return None,
        }
    }
    None
}

/// One card for both bodies: every pair still on the default variation whose item (or an ancestor) has a live twin
/// for `body`'s rig is dressed as that twin (Element: the rig var; ChildItem: the child id with the default var).
/// Other pairs (the other body, a hat variant, a chosen colour variant) are left alone. Colourways stay their own item
/// ids behind the card; each resolves the twin through its parent chain. Returns the items changed. Pure.
pub fn apply_twins(pairs: &mut [(u32, u32)], body: Option<cac_core::Gender>, live: &[LiveTwin], parent_of: &dyn Fn(u32) -> Option<u32>) -> Vec<u32> {
    let Some(rig) = body.and_then(Rig::of_body) else { return Vec::new() };
    let mut changed = Vec::new();
    for (item, var) in pairs.iter_mut() {
        if *var != DEFAULT_VAR {
            continue;
        }
        if let Some(t) = twin_for(*item, rig, live, parent_of) {
            changed.push(*item);
            match t.method {
                Method::Element => *var = rig.var(),
                Method::ChildItem(id) => *item = id,
            }
        }
    }
    changed
}

/// `apply_twins` with the live registry and a parent reader (the live record's +0x04).
pub fn apply_live_twins(pairs: &mut [(u32, u32)], body: Option<cac_core::Gender>, parent_of: &dyn Fn(u32) -> Option<u32>) -> Vec<u32> {
    match LIVE_TWINS.read() {
        Ok(l) if !l.is_empty() => apply_twins(pairs, body, &l, parent_of),
        _ => Vec::new(),
    }
}

/// The card's item for a worn child id (the fallback): the dress readback looks for the card's item.
pub fn card_item_of(worn: u32, live: &[LiveTwin]) -> u32 {
    live.iter().find(|t| t.method == Method::ChildItem(worn)).map_or(worn, |t| t.item)
}

// ------------------------------------------------------------------------------------------------ colourways

// Per-character colourways (findings/DR-fur-suits.md section 2, findings/DX-colour-zones-live.md): one hidden child
// item per (parent, colourway), parent = the card's item or its body twin (Lucia: the fr1 twin), palette +0x1c and
// rows +0x20..+0x22 its own, NO elements (cap / count 0, array null: the title walks the parent chain per var). The
// card stays one card; only the lead whose book names the colourway is dressed with the child. Added through the same
// Reserve + Add as the twin fallback, once per session per (parent, colourway).

/// Our colourway ids: 0xFFFB2001..=0xFFFB2FFF (outside the twin range `ADDED_FIRST..=ADDED_LAST` and the rig vars).
pub const COLOURWAY_FIRST: u32 = 0xFFFB_2001;
pub const COLOURWAY_LAST: u32 = 0xFFFB_2FFF;

pub fn is_colourway(id: u32) -> bool {
    (COLOURWAY_FIRST..=COLOURWAY_LAST).contains(&id)
}

/// One colourway child that stands in the table (or was refused: `id` None, never retried this session).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveColourway {
    pub parent: u32,
    pub cw: cac_core::colourway::Colourway,
    pub id: Option<u32>,
}

pub static LIVE_COLOURWAYS: std::sync::RwLock<Vec<LiveColourway>> = std::sync::RwLock::new(Vec::new());

/// The id for (parent, colourway): the one already given (live), else the lowest id of our range no entry used
/// (refused entries keep theirs reserved: `taken` lists every id handed out this session). None when the range is full.
pub fn colourway_id(live: &[LiveColourway], taken: &[u32], parent: u32, cw: cac_core::colourway::Colourway) -> Option<u32> {
    if let Some(l) = live.iter().find(|l| l.parent == parent && l.cw == cw) {
        return l.id;
    }
    (COLOURWAY_FIRST..=COLOURWAY_LAST).find(|id| !taken.contains(id) && !live.iter().any(|l| l.id == Some(*id)))
}

/// The child record from the parent's live record: key = id, parent = the parent, cap / count 0, array null,
/// palette + rows set (byte 3 of +0x20 kept), everything else (category, material, tag lists) the parent's. Refused
/// unless the parent record is the one named, is zone-tinted (palette non-zero) and the colourway keeps its palette
/// (a palette hash the title may not have loaded is never written).
pub fn build_colourway_record(parent_live: &[u8; REC], id: u32, parent: u32, cw: cac_core::colourway::Colourway) -> Result<[u8; REC], &'static str> {
    let r = Rec::parse(parent_live).ok_or("parent_short")?;
    if !is_colourway(id) {
        return Err("id_not_in_colourway_range");
    }
    if r.key != parent || parent == 0 {
        return Err("parent_key_differs");
    }
    if r.palette == 0 {
        return Err("parent_not_zone_tinted");
    }
    if cw.palette != r.palette {
        return Err("palette_differs_from_parent");
    }
    let mut out = *parent_live;
    out[0..4].copy_from_slice(&id.to_le_bytes());
    out[4..8].copy_from_slice(&parent.to_le_bytes());
    out[8..12].copy_from_slice(&0u32.to_le_bytes());
    out[0xc..0x10].copy_from_slice(&0u32.to_le_bytes());
    out[0x10..0x18].copy_from_slice(&0u64.to_le_bytes());
    out[0x20..0x24].copy_from_slice(&cw.tint_value(r.tint).to_le_bytes());
    Ok(out)
}

/// Before an add: the id is free, ours from before (a DLL reload in the same game session: same key, parent,
/// palette, tint, no elements) or someone else's.
pub fn colourway_id_state(found: Option<&Rec>, src: &[u8; REC]) -> IdState {
    let Some(r) = found else { return IdState::Free };
    match Rec::parse(src) {
        Some(s) if (r.key, r.parent, r.count, r.palette, r.tint) == (s.key, s.parent, 0, s.palette, s.tint) => IdState::Ours,
        _ => IdState::Foreign,
    }
}

/// The readback after the Add.
pub fn verify_colourway(rec: &Rec, src: &[u8; REC]) -> Result<(), &'static str> {
    let s = Rec::parse(src).ok_or("source_short")?;
    if rec.key != s.key {
        return Err("key_differs");
    }
    if rec.parent != s.parent {
        return Err("parent_differs");
    }
    if rec.count != 0 {
        return Err("count_not_zero");
    }
    if rec.palette != s.palette || rec.tint != s.tint {
        return Err("palette_or_rows_differ");
    }
    if (rec.category, rec.material, rec.tag_count) != (s.category, s.material, s.tag_count) {
        return Err("fields_differ_from_source");
    }
    Ok(())
}

/// What the dress paths do with a lead's book: pair `k` (card item `cards[k]`, already twin-applied into
/// `pairs[k]`) with a colourway for `lead` takes the live child of (pairs[k].0, colourway); one not added yet goes to
/// the returned wants (parent, colourway) and the pair stays as it is (black, as on NPCs). Refused entries stay as
/// they are. Returns (changed card items, wants). Pure.
pub fn apply_colourways(
    pairs: &mut [(u32, u32)],
    cards: &[u32],
    lead: Option<cac_core::colourway::Lead>,
    book: &cac_core::colourway::ColourwayBook,
    live: &[LiveColourway],
) -> (Vec<u32>, Vec<(u32, cac_core::colourway::Colourway)>) {
    let (mut changed, mut wants) = (Vec::new(), Vec::new());
    let Some(lead) = lead else { return (changed, wants) };
    for (k, (item, _)) in pairs.iter_mut().enumerate() {
        let card = cards.get(k).copied().unwrap_or(*item);
        let Some(cw) = book.get(lead, card) else { continue };
        match live.iter().find(|l| l.parent == *item && l.cw == cw) {
            Some(LiveColourway { id: Some(id), .. }) => {
                changed.push(card);
                *item = *id;
            }
            Some(_) => {}
            None => {
                if !wants.contains(&(*item, cw)) {
                    wants.push((*item, cw));
                }
            }
        }
    }
    (changed, wants)
}

// ------------------------------------------------------------------------------------------------ when

#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    /// The played character is known (not loading).
    pub loaded: bool,
    /// The Villain Wear menu is open (the world is paused: a quiet moment).
    pub menu_open: bool,
    /// A model change is running.
    pub swap_busy: bool,
    pub done: bool,
    pub faulted: bool,
    /// Player eye colour (Lead scope) is active: allow layout verification & eye child creation before F5 opens.
    pub eye_active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Wait(&'static str),
    Run,
}

/// Once per session, when the title is loaded, no model change runs, and either the menu is open or Lead-scope eye colour is active.
pub fn step(mode: Mode, f: Facts) -> Step {
    if mode == Mode::Off || f.done || f.faulted {
        return Step::Nothing;
    }
    if !f.loaded {
        return Step::Wait("loading");
    }
    if !f.menu_open && !f.eye_active {
        return Step::Wait("menu_closed");
    }
    if f.swap_busy {
        return Step::Wait("model_change_running");
    }
    Step::Run
}

// ------------------------------------------------------------------------------------------------ player eye children

/// Player-only eye colour (owner 12-13: "only touches the player character eye colors"): the player's eye item gets a
/// child of ours with one element, a copy of the chain's default element whose colour texture is the private eye
/// texture (1_3:4821, no NPC head names it), and the dress paths put that child on in place of the eye item. Only the
/// private texture is recoloured, so NPC eyes never change. Ids: the top of our range (twins use the low ids).
pub const EYE_FIRST: u32 = 0xFFFB_00C0;
pub const EYE_LAST: u32 = ADDED_LAST;
/// The eyes slot (category) of a human item.
pub const EYE_CATEGORY: u32 = 0xea24_b45e;

pub fn is_eye_child(id: u32) -> bool {
    (EYE_FIRST..=EYE_LAST).contains(&id)
}

/// An eye child that stands in the table (or was refused: `id` None, never retried this session).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveEye {
    pub parent: u32,
    pub id: Option<u32>,
}

pub static LIVE_EYES: std::sync::RwLock<Vec<LiveEye>> = std::sync::RwLock::new(Vec::new());

/// Eye children the cutscene (and any game-composed) outfits swap in: slots of `parent << 32 | body << 8 | (child -
/// EYE_FIRST)`, 0 = empty. Lock-free: read by the title's add-a-piece hook on every piece.
pub const EYE_SWAP_SLOTS: usize = 8;

pub fn eye_swap_pack(parent: u32, body: u8, child: u32) -> u64 {
    (u64::from(parent) << 32) | (u64::from(body) << 8) | u64::from(child.wrapping_sub(EYE_FIRST) & 0xff)
}

/// The eye child that stands for `item` in a piece a game state is given: `item` is a parent in `slots`, its body (0 =
/// any) is the player's `player_body` (1 male, 2 female, 0 unknown = no swap), so the other lead's eye item and every
/// NPC piece stay as they are. Pure.
pub fn eye_swap_of(slots: &[u64], item: u32, player_body: u8) -> Option<u32> {
    if player_body == 0 || item == 0 {
        return None;
    }
    slots.iter().find(|s| **s != 0 && (**s >> 32) as u32 == item && (((**s >> 8) & 0xff) as u8 == 0 || ((**s >> 8) & 0xff) as u8 == player_body)).map(|s| EYE_FIRST + (*s & 0xff) as u32)
}

/// The id for `parent`'s eye child: the one already given, else the lowest of the eye range not handed out (`taken`).
pub fn eye_id(live: &[LiveEye], taken: &[u32], parent: u32) -> Option<u32> {
    if let Some(l) = live.iter().find(|l| l.parent == parent) {
        return l.id;
    }
    (EYE_FIRST..=EYE_LAST).find(|id| !taken.contains(id) && !live.iter().any(|l| l.id == Some(*id)))
}

/// The eye child's element: the first default element up the item's chain (`chain` = each record's elements, the
/// item first), byte for byte, its colour texture (+0x10) set to `texture`.
pub fn eye_element(chain: &[Vec<[u8; ELEM]>], texture: u64) -> Result<[u8; ELEM], &'static str> {
    let e = chain.iter().flatten().find(|b| u32_at(&b[..], 0) == DEFAULT_VAR).ok_or("no_default_eye_element_in_chain")?;
    if u64_at(&e[..], 8) == 0 {
        return Err("eye_element_has_no_drawable");
    }
    if texture == 0 {
        return Err("no_private_texture");
    }
    let mut out = *e;
    out[0x10..0x18].copy_from_slice(&texture.to_le_bytes());
    Ok(out)
}

/// What the dress paths do while a player eye colour is set: each eye item (`is_eye`) with a live child takes it;
/// one without a child goes to the returned wants and stays as it is until the child stands. Refused parents stay.
/// The variation stays the pair's (as colourways).
/// Returns (changed items, wants). Pure.
pub fn apply_eye_children(pairs: &mut [(u32, u32)], is_eye: &dyn Fn(u32) -> bool, live: &[LiveEye]) -> (Vec<u32>, Vec<u32>) {
    let (mut changed, mut wants) = (Vec::new(), Vec::new());
    for (item, _) in pairs.iter_mut() {
        if is_eye_child(*item) || !is_eye(*item) {
            continue;
        }
        match live.iter().find(|l| l.parent == *item) {
            Some(LiveEye { id: Some(id), .. }) => {
                changed.push(*item);
                *item = *id;
            }
            Some(_) => {}
            None => wants.push(*item),
        }
    }
    (changed, wants)
}

// ------------------------------------------------------------------------------------------------ skin-matched extension layers

/// Dynamic skin-matched extension layer children for Lucia, Jason, and any swapped `fr1`/`mr1` model:
/// copies the target ped's live `bodylowers`/`bodyuppers` `(colour, normal, h4c)` or extension-supplied
/// texture/drawable overrides onto a hidden child record of the working base item with zero pack holds.
pub const SKIN_FIRST: u32 = 0xFFFB_3001;
pub const SKIN_LAST: u32 = 0xFFFB_30FF;
pub const BODY_LOWERS_CAT: u32 = 0x4492_5bfd;
pub const BODY_UPPERS_CAT: u32 = 0x3817_131d;
pub const FO1_LOWER_DRAWABLE: u64 = 0x67d9_5e22_aaa3_f03e; // feet_fo1_000_nude_cull

/// Leaf metaped records (`9b098d4e` Lucia eye, `90355d25` Jason eye) carry `tint = 0x00000000` and inherit white
/// (`ffffff00`) from their parent only while `count == 0`. Once our synthetic child carries its own element, a zero
/// tint multiplies the texture pure black — normalize zero tint to white `[0xff, 0xff, 0xff, 0x00]`.
pub fn ensure_white_tint(raw: &mut [u8; REC]) {
    if raw[0x20..0x24] == [0, 0, 0, 0] {
        raw[0x20..0x24].copy_from_slice(&[0xff, 0xff, 0xff, 0x00]);
    }
}

/// Maps any live synthetic child ID (eye, skin, or colourway) back to its original parent item ID so collection
/// dress can safely fall back to the parent if the child is ever refused.
pub fn parent_of_added_child(id: u32) -> Option<u32> {
    if is_eye_child(id) {
        return LIVE_EYES.try_read().ok()?.iter().find(|l| l.id == Some(id)).map(|l| l.parent);
    }
    if is_skin_child(id) {
        return LIVE_SKINS.try_read().ok()?.iter().find(|l| l.id == Some(id)).map(|l| l.key.base);
    }
    if is_colourway(id) {
        return LIVE_COLOURWAYS.try_read().ok()?.iter().find(|l| l.id == Some(id)).map(|l| l.parent);
    }
    None
}

pub fn is_skin_child(id: u32) -> bool {
    (SKIN_FIRST..=SKIN_LAST).contains(&id)
}

/// True when `worn` satisfies `item` via a live skin-matched child record or resolved extension item.
pub fn worn_has_skin_child(worn: &[u32], item: u32) -> bool {
    if !crate::addon_host::is_loaded() {
        return false;
    }
    let Ok(g) = LIVE_SKINS.try_read() else { return false };
    let entries: Vec<crate::addon_host::LiveSkinEntry> = g
        .iter()
        .map(|l| crate::addon_host::LiveSkinEntry {
            base: l.key.base,
            var: l.key.var,
            drawable: l.key.drawable,
            colour: l.key.colour,
            normal: l.key.normal,
            h4c: l.key.h4c,
            child_id: l.id.unwrap_or(0),
        })
        .collect();
    crate::addon_host::worn_satisfies_item(worn, item, &entries)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkinKey {
    pub base: u32,
    pub var: u32,
    pub drawable: u64,
    pub colour: u64,
    pub normal: u64,
    pub h4c: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveSkin {
    pub key: SkinKey,
    pub id: Option<u32>,
}

pub static LIVE_SKINS: std::sync::RwLock<Vec<LiveSkin>> = std::sync::RwLock::new(Vec::new());

pub fn skin_id(live: &[LiveSkin], taken: &[u32], key: SkinKey) -> Option<u32> {
    if let Some(l) = live.iter().find(|l| l.key == key) {
        return l.id;
    }
    (SKIN_FIRST..=SKIN_LAST).find(|id| !taken.contains(id) && !live.iter().any(|l| l.id == Some(*id)))
}

/// Builds a `DEFAULT_VAR` element for a skin-matched bare-layer child from the base item's parent chain,
/// taking `drawable_ovr` when non-zero else the mesh drawable for `style_var` (falling back to `DEFAULT_VAR`),
/// and substituting `(colour, normal, h4c)`.
pub fn skin_element(
    chain: &[Vec<[u8; ELEM]>],
    style_var: u32,
    drawable_ovr: u64,
    colour: u64,
    normal: u64,
    h4c: u64,
) -> Result<[u8; ELEM], &'static str> {
    let base_el = chain
        .iter()
        .flatten()
        .find(|b| u32_at(&b[..], 0) == DEFAULT_VAR && u64_at(&b[..], 8) != 0)
        .ok_or("no_default_skin_element_in_chain")?;
    let drawable = if drawable_ovr != 0 {
        drawable_ovr
    } else {
        chain
            .iter()
            .flatten()
            .find(|b| u32_at(&b[..], 0) == style_var && u64_at(&b[..], 8) != 0)
            .map(|b| u64_at(&b[..], 8))
            .unwrap_or_else(|| u64_at(&base_el[..], 8))
    };
    if drawable == 0 {
        return Err("skin_element_has_no_drawable");
    }
    if colour == 0 {
        return Err("skin_colour_zero");
    }
    let mut out = *base_el;
    out[0..4].copy_from_slice(&DEFAULT_VAR.to_le_bytes());
    out[0x08..0x10].copy_from_slice(&drawable.to_le_bytes());
    out[0x10..0x18].copy_from_slice(&colour.to_le_bytes());
    if normal != 0 {
        out[0x18..0x20].copy_from_slice(&normal.to_le_bytes());
    }
    if h4c != 0 {
        out[0x20..0x28].copy_from_slice(&h4c.to_le_bytes());
    }
    Ok(out)
}

/// Resolves registered extension cards in `pairs` via `addon_host::resolve_skin_item` into direct rewrites
/// or synthetic skin-matched child records. Returns `(changed_bases, wants)`.
pub fn apply_skin_children(
    pairs: &mut [(u32, u32)],
    lower_skin: Option<(u64, u64, u64)>,
    upper_skin: Option<(u64, u64, u64)>,
    live: &[LiveSkin],
) -> (Vec<u32>, Vec<SkinKey>) {
    apply_skin_children_with(pairs, lower_skin, upper_skin, live, |item, var, lower, upper| {
        crate::addon_host::resolve_skin_item(item, var, lower, upper)
    })
}

pub fn apply_skin_children_with(
    pairs: &mut [(u32, u32)],
    lower_skin: Option<(u64, u64, u64)>,
    upper_skin: Option<(u64, u64, u64)>,
    live: &[LiveSkin],
    resolve: impl Fn(u32, u32, Option<(u64, u64, u64)>, Option<(u64, u64, u64)>) -> Option<crate::addon_host::SkinResolution>,
) -> (Vec<u32>, Vec<SkinKey>) {
    use crate::addon_host::{SKIN_ACTION_CHILD, SKIN_ACTION_REWRITE};
    let (mut changed, mut wants) = (Vec::new(), Vec::new());
    for (item, var) in pairs.iter_mut() {
        let Some(res) = resolve(*item, *var, lower_skin, upper_skin) else { continue };
        match res.action {
            SKIN_ACTION_REWRITE => {
                *item = res.base;
                *var = if res.var == 0 { DEFAULT_VAR } else { res.var };
                changed.push(res.base);
            }
            SKIN_ACTION_CHILD => {
                let key = SkinKey {
                    base: res.base,
                    var: if res.var == 0 { DEFAULT_VAR } else { res.var },
                    drawable: res.drawable,
                    colour: res.colour,
                    normal: res.normal,
                    h4c: res.h4c,
                };
                let fb_var = if res.fallback_var == 0 { DEFAULT_VAR } else { res.fallback_var };
                match live.iter().find(|l| l.key == key) {
                    Some(LiveSkin { id: Some(id), .. }) => {
                        *item = *id;
                        *var = DEFAULT_VAR;
                        changed.push(key.base);
                    }
                    Some(_) => {
                        if res.force_base {
                            *item = key.base;
                            *var = fb_var;
                        }
                    }
                    None => {
                        if !wants.contains(&key) {
                            wants.push(key);
                        }
                        if res.force_base {
                            *item = key.base;
                            *var = fb_var;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (changed, wants)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eye_children_take_the_top_of_our_range_and_keep_clear_of_twins() {
        assert!(is_added(EYE_FIRST) && is_added(EYE_LAST) && !is_eye_child(NEW_ID) && !is_colourway(EYE_FIRST));
        let live = [LiveEye { parent: 1, id: Some(EYE_FIRST) }, LiveEye { parent: 2, id: None }];
        assert_eq!(eye_id(&live, &[EYE_FIRST, EYE_FIRST + 1], 1), Some(EYE_FIRST));
        assert_eq!(eye_id(&live, &[EYE_FIRST, EYE_FIRST + 1], 2), None, "refused: never retried");
        assert_eq!(eye_id(&live, &[EYE_FIRST, EYE_FIRST + 1], 3), Some(EYE_FIRST + 2));
    }

    #[test]
    fn the_eye_element_is_the_chains_default_with_the_private_texture() {
        let mut other = [0u8; ELEM];
        other[0..4].copy_from_slice(&HAT_VAR.to_le_bytes());
        let mut dflt = [0u8; ELEM];
        dflt[0..4].copy_from_slice(&DEFAULT_VAR.to_le_bytes());
        dflt[8..16].copy_from_slice(&0x1234u64.to_le_bytes());
        dflt[0x10..0x18].copy_from_slice(&0x1766u64.to_le_bytes());
        dflt[0x18] = 0x77;
        let chain = vec![Vec::new(), vec![other, dflt]];
        let e = eye_element(&chain, 0xbee1).unwrap();
        let p = Elem::parse(&e).unwrap();
        assert_eq!((p.var, p.drawable, p.colour, e[0x18]), (DEFAULT_VAR, 0x1234, 0xbee1, 0x77));
        assert_eq!(eye_element(&[vec![other]], 0xbee1), Err("no_default_eye_element_in_chain"));
        assert_eq!(eye_element(&chain, 0), Err("no_private_texture"));
    }

    #[test]
    fn eye_swap_is_for_the_players_body_only() {
        let a = eye_swap_pack(0x9b098d4e, 2, EYE_FIRST + 1);
        let b = eye_swap_pack(0x9035_5d25, 1, EYE_FIRST + 2);
        let slots = [a, b, 0];
        assert_eq!(eye_swap_of(&slots, 0x9b098d4e, 2), Some(EYE_FIRST + 1));
        assert_eq!(eye_swap_of(&slots, 0x9b098d4e, 1), None, "the other lead is the player: his eyes are not hers");
        assert_eq!(eye_swap_of(&slots, 0x9035_5d25, 1), Some(EYE_FIRST + 2));
        assert_eq!(eye_swap_of(&slots, 0x1234, 2), None, "no NPC piece");
        assert_eq!(eye_swap_of(&slots, 0x9b098d4e, 0), None, "player unknown");
        assert_eq!(eye_swap_of(&[eye_swap_pack(7, 0, EYE_FIRST)], 7, 1), Some(EYE_FIRST), "body 0 = any");
        assert_eq!(eye_swap_of(&[0], 0, 1), None);
    }

    #[test]
    fn only_eye_items_with_a_live_child_are_swapped() {
        let live = [LiveEye { parent: 0xe1, id: Some(EYE_FIRST) }, LiveEye { parent: 0xe3, id: None }];
        let is_eye = |i: u32| matches!(i, 0xe1 | 0xe2 | 0xe3);
        let mut pairs = [(0xe1, 5), (0xa, 1), (0xe2, 0), (0xe3, 0), (EYE_FIRST + 1, 0)];
        let (changed, wants) = apply_eye_children(&mut pairs, &is_eye, &live);
        assert_eq!(changed, [0xe1]);
        assert_eq!(wants, [0xe2]);
        assert_eq!(pairs, [(EYE_FIRST, 5), (0xa, 1), (0xe2, 0), (0xe3, 0), (EYE_FIRST + 1, 0)]);
    }
    use cac_core::Gender;

    /// 840d4b5a element 0 as the file has it from the var on (file +0x2c..+0x58), the rest zero.
    fn donor_elem_real() -> [u8; ELEM] {
        let h = "901ce244000000002d662ead26a7fb9daee7a5996f61e21a0c5202baa863a75d015b4801dde8348901000000";
        let mut e = [0u8; ELEM];
        for i in 0..h.len() / 2 {
            e[i] = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap();
        }
        e
    }

    #[test]
    fn mode_defaults_off_and_parses() {
        assert_eq!(parse_mode("").0, Mode::Off);
        assert_eq!(parse_mode("add_items = dump\n").0, Mode::Dump);
        assert_eq!(parse_mode("ADD_ITEMS = On # x\n").0, Mode::On);
        let (m, w) = parse_mode("add_items = yes\n");
        assert_eq!(m, Mode::Off);
        assert!(w.is_some());
    }

    #[test]
    fn real_records_decode() {
        let b = Rec::parse(&FILE_REC_BEACHY).unwrap();
        assert_eq!((b.key, b.parent, b.cap, b.count, b.elems, b.category, b.tint, b.tag_count), (BEACHY, BEACHY_PARENT, 0, 0, 0, 0x864b03ae, 0x00ffffff, 4));
        let p = Rec::parse(&FILE_REC_BEACHY_PARENT).unwrap();
        assert_eq!((p.key, p.parent, p.count, p.category, p.palette), (BEACHY_PARENT, 0, 6, 0x864b03ae, 0xa7c8d8e0));
        let d = Rec::parse(&FILE_REC_DONOR).unwrap();
        assert_eq!((d.key, d.count, d.category), (DONOR, 4, 0x864b03ae));
        let m = Rec::parse(&FILE_REC_MIXED).unwrap();
        assert_eq!((m.key, m.count, m.category), (MIXED, 6, 0xeabe0032));
        // the mixed record: fr1 default, mr1 for the other five (DN s1.3)
        assert_ne!(FILE_ELEMS_MIXED[0].drawable, FILE_ELEMS_MIXED[1].drawable);
        assert!(FILE_ELEMS_MIXED[1..].iter().all(|e| e.drawable == FILE_ELEMS_MIXED[1].drawable));
        assert_eq!(FILE_ELEMS_BEACHY_PARENT[0].drawable, 0xeddbdd0766d3476c);
        for (id, _, rec, els) in DUMPED {
            let r = Rec::parse(rec).unwrap();
            assert_eq!(r.key, id);
            assert_eq!(r.count as usize, els.len());
        }
        // our rig vars are no var of any dumped record
        for (.., els) in DUMPED {
            assert!(els.iter().all(|e| e.var != VAR_MR1 && e.var != VAR_FR1));
        }
    }

    #[test]
    fn live_equal_to_file_passes_and_a_difference_fails() {
        let live = Rec::parse(&FILE_REC_DONOR).unwrap();
        assert!(check_record(&live, &FILE_REC_DONOR).iter().all(Check::ok));
        let mut moved = live;
        moved.parent = 1;
        assert!(check_record(&moved, &FILE_REC_DONOR).iter().any(|c| c.what == "parent" && !c.ok()));
        let e = Elem::parse(&donor_elem_real()).unwrap();
        assert_eq!((e.var, e.drawable, e.b28), (DEFAULT_VAR, FILE_ELEMS_DONOR[0].drawable, 1));
        assert!(check_elements(&[e], &FILE_ELEMS_DONOR[..1]).iter().all(Check::ok));
        // the parser's file offsets read as memory (var at +0x2c) fail: the dump tells the two layouts apart
        let mut shifted = [0u8; ELEM];
        shifted[0x2c..].copy_from_slice(&donor_elem_real()[..ELEM - 0x2c]);
        assert!(!check_elements(&[Elem::parse(&shifted).unwrap()], &FILE_ELEMS_DONOR[..1]).iter().all(Check::ok));
        assert!(!check_elements(&[e], FILE_ELEMS_DONOR).iter().all(Check::ok));
    }

    #[test]
    fn layout_needs_every_record_found_and_matching() {
        let r = Rec::parse(&FILE_REC_BEACHY).unwrap();
        let ok = Seen { rec: Some(r), checks: check_record(&r, &FILE_REC_BEACHY), ..Default::default() };
        assert!(layout_verified(&[(BEACHY, &ok)]).is_ok());
        assert_eq!(layout_verified(&[(BEACHY, &ok), (DONOR, &Seen::default())]), Err("record_840d4b5a_not_found".into()));
        let mut bad = ok.clone();
        bad.checks.push(Check { what: "e0.drawable".into(), live: 1, file: 2 });
        assert!(layout_verified(&[(BEACHY, &bad)]).unwrap_err().contains("e0.drawable"));
    }

    #[test]
    fn twin_element_is_the_donors_with_the_rig_var() {
        let mut hat = donor_elem_real();
        hat[0..4].copy_from_slice(&HAT_VAR.to_le_bytes());
        let want = file_drawable(DONOR, DEFAULT_VAR);
        assert_eq!(want, Some(0x9dfba726ad2e662d));
        let e = build_element(&[hat, donor_elem_real()], DEFAULT_VAR, VAR_MR1, want).unwrap();
        assert_eq!(u32::from_le_bytes(e[0..4].try_into().unwrap()), VAR_MR1);
        assert_eq!(e[4..], donor_elem_real()[4..]);
        assert_eq!(build_element(&[hat], DEFAULT_VAR, VAR_MR1, want), Err("donor_has_no_such_element"));
        let mut wrong = donor_elem_real();
        wrong[8] ^= 1;
        assert_eq!(build_element(&[wrong], DEFAULT_VAR, VAR_MR1, want), Err("donor_drawable_differs_from_file"));
        assert!(build_element(&[wrong], DEFAULT_VAR, VAR_MR1, None).is_ok());
    }

    #[test]
    fn beachy_takes_the_element_method_and_a_base_record_the_child() {
        let beachy = Rec::parse(&FILE_REC_BEACHY).unwrap();
        assert_eq!(method_for(&beachy, 0), Method::Element);
        assert!(element_write_ok(&beachy, false).is_ok());
        assert_eq!(element_write_ok(&beachy, true), Err("rig_var_already_in_chain"));
        let base = Rec::parse(&FILE_REC_BEACHY_PARENT).unwrap();
        assert_eq!(method_for(&base, 2), Method::ChildItem(ADDED_FIRST + 2));
        assert_eq!(element_write_ok(&base, false), Err("record_owns_elements"));
        let after = Rec { cap: 1, count: 1, elems: 0x7000_0000, ..beachy };
        let mut el = Elem::parse(&donor_elem_real()).unwrap();
        el.var = VAR_MR1;
        assert_eq!(verify_element_write(&after, Some(&el), VAR_MR1, 0x9dfba726ad2e662d, 0x7000_0000), Ok(()));
        assert_eq!(verify_element_write(&after, Some(&el), VAR_MR1, 0x9dfba726ad2e662d, 0x7000_0008), Err("record_fields_differ"));
        assert_eq!(verify_element_write(&after, None, VAR_MR1, 0x9dfba726ad2e662d, 0x7000_0000), Err("element_unreadable"));
    }

    #[test]
    fn child_record_is_the_items_with_new_key_and_one_element() {
        let src = build_child_record(&FILE_REC_BEACHY, NEW_ID, 0x1234_5678_9000).unwrap();
        let r = Rec::parse(&src).unwrap();
        assert_eq!((r.key, r.parent, r.cap, r.count, r.elems), (NEW_ID, BEACHY, 1, 1, 0x1234_5678_9000));
        assert_eq!(src[0x18..], FILE_REC_BEACHY[0x18..]);
        assert_eq!(build_child_record(&FILE_REC_BEACHY, BEACHY, 1), Err("id_not_in_our_range"));
        assert_eq!(build_child_record(&FILE_REC_BEACHY, NEW_ID, 0), Err("no_element_buffer"));
        let d = 0x9dfba726ad2e662d;
        let mut live = r;
        live.elems = 0x6000_0000;
        let e = Elem::parse(&donor_elem_real()).unwrap();
        assert_eq!(id_state(None, NEW_ID, BEACHY, d), IdState::Free);
        assert_eq!(id_state(Some((&live, Some(&e))), NEW_ID, BEACHY, d), IdState::Ours);
        assert_eq!(id_state(Some((&Rec::parse(&FILE_REC_DONOR).unwrap(), None)), NEW_ID, BEACHY, d), IdState::Foreign);
        assert_eq!(verify_child(&live, Some(&e), &src, d), Ok(()));
        assert_eq!(verify_child(&Rec { elems: 0x1234_5678_9000, ..live }, Some(&e), &src, d), Err("element_array_not_copied"));
        assert_eq!(verify_child(&Rec { parent: 0, ..live }, Some(&e), &src, d), Err("parent_differs"));
    }

    #[test]
    fn added_ids_are_in_our_range_only() {
        assert!(is_added(NEW_ID) && is_added(ADDED_LAST));
        assert!(!is_added(0xFFFB_75BB) && !is_added(0xFFFB_BFDB) && !is_added(BEACHY));
        for (id, ..) in DUMPED {
            assert!(!is_added(id));
        }
    }

    #[test]
    fn room_only_without_any_move_or_rehash() {
        let ok = TableHdr { cap: 35_000, count: 19_900, records: 0x1000_0000, groups: 2048, used: 19_900, index: 0x2000_0000, built: 1 };
        assert_eq!(ok.rehash_at(), 28_508);
        assert!(ok.room_for_one().is_ok());
        assert_eq!(TableHdr { count: 35_000, ..ok }.room_for_one(), Err("no_free_capacity"));
        assert_eq!(TableHdr { used: 28_508, ..ok }.room_for_one(), Err("index_would_rehash"));
        assert_eq!(TableHdr { built: 0, ..ok }.room_for_one(), Err("table_not_built"));
        assert_eq!(TableHdr { cap: 40_000, ..ok }.room_for_one(), Err("past_the_35000_reserve"));
        assert_eq!(TableHdr { groups: 3000, ..ok }.room_for_one(), Err("index_groups_implausible"));
        let mut raw = [0u8; TABLE];
        raw[8..12].copy_from_slice(&35_000u32.to_le_bytes());
        raw[0xc..0x10].copy_from_slice(&19_900u32.to_le_bytes());
        raw[0x18..0x1c].copy_from_slice(&2048u32.to_le_bytes());
        raw[0x28] = 1;
        let h = TableHdr::parse(&raw).unwrap();
        assert_eq!((h.cap, h.count, h.groups, h.built), (35_000, 19_900, 2048, 1));
    }

    #[test]
    fn one_card_picks_the_variation_by_body() {
        let none = |_: u32| None;
        let live = [LiveTwin { item: BEACHY, rig: Rig::Mr1, method: Method::Element }];
        let look = vec![(BEACHY, DEFAULT_VAR), (0x1111_1111, DEFAULT_VAR)];
        // Jason / male models: the added mr1 variation
        let mut p = look.clone();
        assert_eq!(apply_twins(&mut p, Some(Gender::Male), &live, &none), vec![BEACHY]);
        assert_eq!(p, vec![(BEACHY, VAR_MR1), (0x1111_1111, DEFAULT_VAR)]);
        // Lucia: the item's own fr1 default
        let mut p = look.clone();
        assert!(apply_twins(&mut p, Some(Gender::Female), &live, &none).is_empty());
        assert_eq!(p, look);
        // unknown body: unchanged
        let mut p = look.clone();
        assert!(apply_twins(&mut p, None, &live, &none).is_empty());
        assert_eq!(p, look);
        // a hat variant or a chosen variation is left alone
        let mut p = vec![(BEACHY, HAT_VAR)];
        apply_twins(&mut p, Some(Gender::Male), &live, &none);
        assert_eq!(p, vec![(BEACHY, HAT_VAR)]);
        // nothing live: unchanged
        let mut p = look.clone();
        assert!(apply_twins(&mut p, Some(Gender::Male), &[], &none).is_empty());
        // the fallback: the same card dresses the hidden child id on the twin's body
        let child = [LiveTwin { item: BEACHY, rig: Rig::Mr1, method: Method::ChildItem(NEW_ID) }];
        let mut p = look.clone();
        apply_twins(&mut p, Some(Gender::Male), &child, &none);
        assert_eq!(p[0], (NEW_ID, DEFAULT_VAR));
        assert_eq!(card_item_of(NEW_ID, &child), BEACHY);
        assert_eq!(card_item_of(0x1111_1111, &child), 0x1111_1111);
        // an fr1 twin (fur on Lucia) is the mirror case
        let fur = [LiveTwin { item: 0x2222_2222, rig: Rig::Fr1, method: Method::Element }];
        let mut p = vec![(0x2222_2222, DEFAULT_VAR)];
        apply_twins(&mut p, Some(Gender::Female), &fur, &none);
        assert_eq!(p, vec![(0x2222_2222, VAR_FR1)]);
        let mut p = vec![(0x2222_2222, DEFAULT_VAR)];
        apply_twins(&mut p, Some(Gender::Male), &fur, &none);
        assert_eq!(p, vec![(0x2222_2222, DEFAULT_VAR)]);
    }

    #[test]
    fn colourways_behind_one_card_inherit_a_base_twin() {
        // fur suit base b with colourway children c1, c2 (0 elements each); the fr1 twin element sits on the base
        let (b, c1, c2, other) = (0x3000_0000u32, 0x3000_0001u32, 0x3000_0002u32, 0x4000_0000u32);
        let parent = move |i: u32| match i {
            x if x == c1 || x == c2 => Some(b),
            x if x == b => Some(0),
            _ => None,
        };
        let live = [LiveTwin { item: b, rig: Rig::Fr1, method: Method::Element }];
        let mut p = vec![(c1, DEFAULT_VAR), (c2, DEFAULT_VAR), (b, DEFAULT_VAR), (other, DEFAULT_VAR)];
        assert_eq!(apply_twins(&mut p, Some(Gender::Female), &live, &parent), vec![c1, c2, b]);
        assert_eq!(p, vec![(c1, VAR_FR1), (c2, VAR_FR1), (b, VAR_FR1), (other, DEFAULT_VAR)]);
        // male bodies keep each colourway's own default
        let mut p = vec![(c1, DEFAULT_VAR)];
        assert!(apply_twins(&mut p, Some(Gender::Male), &live, &parent).is_empty());
        // a child-item fallback on the base does not stand for its colourways
        let child = [LiveTwin { item: b, rig: Rig::Fr1, method: Method::ChildItem(NEW_ID) }];
        let mut p = vec![(c1, DEFAULT_VAR), (b, DEFAULT_VAR)];
        apply_twins(&mut p, Some(Gender::Female), &child, &parent);
        assert_eq!(p, vec![(c1, DEFAULT_VAR), (NEW_ID, DEFAULT_VAR)]);
        // Beachy: the twin on 935c3e48 itself, its parent never consulted for it
        let beachy = [LiveTwin { item: BEACHY, rig: Rig::Mr1, method: Method::Element }];
        let par = |i: u32| (i == BEACHY).then_some(BEACHY_PARENT);
        assert_eq!(twin_for(BEACHY, Rig::Mr1, &beachy, &par), Some(beachy[0]));
        assert_eq!(twin_for(BEACHY_PARENT, Rig::Mr1, &beachy, &par), None);
        // a looping chain ends
        let lp = |i: u32| Some(i ^ 1);
        assert_eq!(twin_for(0x10, Rig::Mr1, &beachy, &lp), None);
    }

    #[test]
    fn twins_file_adds_rows_after_the_proof() {
        let (t, w) = parse_twins("# fur\n7fe398da\t918a3c27\tfr1\n935c3e48 840d4b5a mr1\nbad line\nabc def mr2\n6df7e091 0x1a2b3c4d FR1 4c281f72\n");
        assert_eq!(t[0], DEFAULT_TWINS[0]);
        assert_eq!(t.len(), 3);
        assert_eq!(t[1], TwinSpec { item: 0x7fe398da, donor: 0x918a3c27, donor_var: DEFAULT_VAR, rig: Rig::Fr1 });
        assert_eq!(t[2], TwinSpec { item: 0x6df7e091, donor: 0x1a2b3c4d, donor_var: 0x4c281f72, rig: Rig::Fr1 });
        assert_eq!(w.len(), 2);
        assert_eq!(parse_twins("").0, DEFAULT_TWINS.to_vec());
    }

    #[test]
    fn runs_once_with_the_menu_open() {
        let f = Facts { loaded: true, menu_open: true, ..Default::default() };
        assert_eq!(step(Mode::Off, f), Step::Nothing);
        assert_eq!(step(Mode::Dump, f), Step::Run);
        assert_eq!(step(Mode::On, Facts { loaded: false, ..f }), Step::Wait("loading"));
        assert_eq!(step(Mode::On, Facts { menu_open: false, ..f }), Step::Wait("menu_closed"));
        assert_eq!(step(Mode::On, Facts { menu_open: false, eye_active: true, ..f }), Step::Run);
        assert_eq!(step(Mode::On, Facts { swap_busy: true, ..f }), Step::Wait("model_change_running"));
        assert_eq!(step(Mode::On, Facts { done: true, ..f }), Step::Nothing);
        assert_eq!(step(Mode::On, Facts { faulted: true, ..f }), Step::Nothing);
    }

    fn apex_rec() -> [u8; REC] {
        let mut b = [0u8; REC];
        b[0..4].copy_from_slice(&0x6df7_e091u32.to_le_bytes());
        b[8..12].copy_from_slice(&2u32.to_le_bytes());
        b[0xc..0x10].copy_from_slice(&2u32.to_le_bytes());
        b[0x10..0x18].copy_from_slice(&0x1234_5000u64.to_le_bytes());
        b[0x18..0x1c].copy_from_slice(&0x0e00_00d7u32.to_le_bytes());
        b[0x1c..0x20].copy_from_slice(&0x1a5e_6fbfu32.to_le_bytes());
        b[0x20..0x24].copy_from_slice(&[0, 0, 0, 0xff]);
        b[0x24..0x28].copy_from_slice(&0xbeea_0032u32.to_le_bytes());
        b
    }

    fn cw(rows: [u8; 3]) -> cac_core::colourway::Colourway {
        cac_core::colourway::Colourway { palette: 0x1a5e_6fbf, rows }
    }

    #[test]
    fn colourway_id_choice() {
        let a = cw([0x39, 0x06, 0]);
        let b = cw([0xe9, 0xe8, 0]);
        assert_eq!(colourway_id(&[], &[], 0x6df7e091, a), Some(COLOURWAY_FIRST));
        let live = [LiveColourway { parent: 0x6df7e091, cw: a, id: Some(COLOURWAY_FIRST) }];
        assert_eq!(colourway_id(&live, &[COLOURWAY_FIRST], 0x6df7e091, a), Some(COLOURWAY_FIRST), "cached per session");
        assert_eq!(colourway_id(&live, &[COLOURWAY_FIRST], 0x6df7e091, b), Some(COLOURWAY_FIRST + 1));
        assert_eq!(colourway_id(&live, &[COLOURWAY_FIRST, COLOURWAY_FIRST + 1], 0xFFFB_0002, a), Some(COLOURWAY_FIRST + 2), "same colours on the fr1 twin: own child");
        let refused = [LiveColourway { parent: 1, cw: a, id: None }];
        assert_eq!(colourway_id(&refused, &[COLOURWAY_FIRST], 1, a), None, "refused: never retried");
        let all: Vec<u32> = (COLOURWAY_FIRST..=COLOURWAY_LAST).collect();
        assert_eq!(colourway_id(&[], &all, 1, a), None);
        assert!(is_colourway(0xFFFB_2001) && !is_colourway(ADDED_FIRST) && !is_colourway(VAR_MR1) && !is_added(COLOURWAY_FIRST));
    }

    #[test]
    fn colourway_record_build_and_checks() {
        let p = apex_rec();
        let a = cw([0x39, 0x06, 0]);
        let out = build_colourway_record(&p, COLOURWAY_FIRST, 0x6df7e091, a).unwrap();
        let r = Rec::parse(&out).unwrap();
        assert_eq!((r.key, r.parent, r.cap, r.count, r.elems), (COLOURWAY_FIRST, 0x6df7e091, 0, 0, 0), "no elements");
        assert_eq!((r.palette, r.tint.to_le_bytes()), (0x1a5e6fbf, [0x39, 0x06, 0, 0xff]), "rows set, byte 3 kept");
        assert_eq!(&out[0x18..0x1c], &p[0x18..0x1c]);
        assert_eq!(&out[0x24..], &p[0x24..], "the rest is the parent's");
        assert_eq!(build_colourway_record(&p, ADDED_FIRST, 0x6df7e091, a), Err("id_not_in_colourway_range"));
        assert_eq!(build_colourway_record(&p, COLOURWAY_FIRST, 0x918a3c27, a), Err("parent_key_differs"));
        assert_eq!(build_colourway_record(&p, COLOURWAY_FIRST, 0x6df7e091, cac_core::colourway::Colourway { palette: 0xa7c8d8e0, rows: [1, 1, 1] }), Err("palette_differs_from_parent"));
        let mut flat = p;
        flat[0x1c..0x20].fill(0);
        assert_eq!(build_colourway_record(&flat, COLOURWAY_FIRST, 0x6df7e091, a), Err("parent_not_zone_tinted"));
        assert_eq!(colourway_id_state(None, &out), IdState::Free);
        assert_eq!(colourway_id_state(Some(&r), &out), IdState::Ours);
        assert_eq!(colourway_id_state(Some(&Rec::parse(&p).unwrap()), &out), IdState::Foreign);
        assert_eq!(verify_colourway(&r, &out), Ok(()));
        let mut bad = r;
        bad.tint = 0xff00_0000;
        assert_eq!(verify_colourway(&bad, &out), Err("palette_or_rows_differ"));
        bad = r;
        bad.count = 1;
        assert_eq!(verify_colourway(&bad, &out), Err("count_not_zero"));
    }

    #[test]
    fn colourway_per_lead_dress() {
        use cac_core::colourway::{ColourwayBook, Lead};
        let (a, b) = (cw([0x39, 0x06, 0]), cw([0xe9, 0xe8, 0]));
        let mut book = ColourwayBook::new();
        book.set(Lead::Jason, 0x6df7e091, Some(a));
        book.set(Lead::Lucia, 0x6df7e091, Some(b));
        // Lucia's pair is already twin-applied (child 0xFFFB0002); the card stays 6df7e091
        let live = [
            LiveColourway { parent: 0x6df7e091, cw: a, id: Some(COLOURWAY_FIRST) },
            LiveColourway { parent: 0xFFFB_0002, cw: b, id: Some(COLOURWAY_FIRST + 1) },
        ];
        let cards = [0x6df7e091, 0x918a3c27];
        let mut j = [(0x6df7e091, DEFAULT_VAR), (0x918a3c27, DEFAULT_VAR)];
        assert_eq!(apply_colourways(&mut j, &cards, Some(Lead::Jason), &book, &live), (vec![0x6df7e091], vec![]));
        assert_eq!(j[0].0, COLOURWAY_FIRST);
        assert_eq!(j[1].0, 0x918a3c27, "no colourway: the item itself");
        let mut l = [(0xFFFB_0002, DEFAULT_VAR), (0x918a3c27, DEFAULT_VAR)];
        assert_eq!(apply_colourways(&mut l, &cards, Some(Lead::Lucia), &book, &live).0, vec![0x6df7e091]);
        assert_eq!(l[0].0, COLOURWAY_FIRST + 1, "Lucia's child sits under the fr1 twin");
        // not added yet: wanted once, the pair unchanged (black)
        let mut n = [(0x6df7e091, DEFAULT_VAR), (0x6df7e091, DEFAULT_VAR)];
        let (c, w) = apply_colourways(&mut n, &[0x6df7e091, 0x6df7e091], Some(Lead::Jason), &book, &[]);
        assert_eq!((c, w), (vec![], vec![(0x6df7e091, a)]));
        assert_eq!(n[0].0, 0x6df7e091);
        // an NPC (no lead) is never changed
        let mut npc = [(0x6df7e091, DEFAULT_VAR)];
        assert_eq!(apply_colourways(&mut npc, &cards, None, &book, &live), (vec![], vec![]));
        assert_eq!(npc[0].0, 0x6df7e091);
    }
    #[test]
    fn colour_fields_do_not_block_layout() {
        let mut r = Rec::parse(&FILE_REC_BEACHY).unwrap();
        r.palette = 0xa7c8_d8e0;
        r.tint = 0;
        let s = Seen { rec: Some(r), checks: check_record(&r, &FILE_REC_BEACHY), ..Default::default() };
        assert!(layout_verified(&[(BEACHY, &s)]).is_ok());
        r.parent ^= 1;
        let s = Seen { rec: Some(r), checks: check_record(&r, &FILE_REC_BEACHY), ..Default::default() };
        assert!(layout_verified(&[(BEACHY, &s)]).is_err());
    }

    #[test]
    fn ensure_white_tint_fixes_leaf_zero_tint_and_addon_child_cloning() {
        let mut raw = [0u8; REC];
        ensure_white_tint(&mut raw);
        assert_eq!(&raw[0x20..0x24], &[0xff, 0xff, 0xff, 0x00]);
        let mut non_zero = [0u8; REC];
        non_zero[0x20..0x24].copy_from_slice(&[0x11, 0x22, 0x33, 0x00]);
        ensure_white_tint(&mut non_zero);
        assert_eq!(&non_zero[0x20..0x24], &[0x11, 0x22, 0x33, 0x00]);

        const ANCHOR: u32 = 0x1111_2222;
        const VIRT_A: u32 = 0xfffb_9001;
        const VIRT_B: u32 = 0xfffb_9002;
        let resolver = |item: u32, _var: u32, _lo: Option<(u64, u64, u64)>, _up: Option<(u64, u64, u64)>| {
            match item {
                VIRT_A | VIRT_B => Some(crate::addon_host::SkinResolution {
                    action: crate::addon_host::SKIN_ACTION_CHILD,
                    force_base: true,
                    base: ANCHOR,
                    var: DEFAULT_VAR,
                    fallback_var: DEFAULT_VAR,
                    drawable: u64::from(item),
                    colour: 0xaa00 + u64::from(item & 0xff),
                    normal: 0xbb00,
                    h4c: 0xcc00,
                }),
                _ => None,
            }
        };

        let mut pairs = [(VIRT_A, DEFAULT_VAR), (VIRT_B, DEFAULT_VAR)];
        let (changed, wants) = apply_skin_children_with(&mut pairs, None, None, &[], resolver);
        assert!(changed.is_empty());
        assert_eq!(wants.len(), 2);
        assert!(wants.iter().all(|w| w.base == ANCHOR && w.normal == 0xbb00 && w.h4c == 0xcc00));
        assert!(pairs.iter().all(|(i, v)| *i == ANCHOR && *v == DEFAULT_VAR));

        let live: Vec<LiveSkin> = wants
            .iter()
            .enumerate()
            .map(|(k, &key)| LiveSkin { key, id: Some(SKIN_FIRST + k as u32) })
            .collect();
        let mut pairs2 = [(VIRT_A, DEFAULT_VAR), (VIRT_B, DEFAULT_VAR)];
        let (changed2, wants2) = apply_skin_children_with(&mut pairs2, None, None, &live, resolver);
        assert!(wants2.is_empty());
        assert_eq!(changed2.len(), 2);
        assert_eq!(pairs2[0].0, SKIN_FIRST);
        assert_eq!(pairs2[1].0, SKIN_FIRST + 1);
    }
}
