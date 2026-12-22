use crate::title::native_jobs::image::{base, unchanged};
use std::mem::offset_of;
use std::ptr;

const IMAGE: usize = 0xb10_0000;
pub(super) const TABLES: usize = 64;

#[repr(C)]
pub(super) struct Array {
    pub(super) room: u32,
    pub(super) count: u32,
    pub(super) items: *mut u8,
}

#[repr(C, align(64))]
pub(super) struct Own {
    pub(super) begin: usize,
    pub(super) end: usize,
    pub(super) late: Array,
    pub(super) parts: [Array; TABLES],
    pub(super) bodies: [Array; TABLES],
}

pub(super) const BEGIN: usize = offset_of!(Own, begin);
pub(super) const END: usize = offset_of!(Own, end);
pub(super) const LATE: usize = offset_of!(Own, late);
pub(super) const PARTS: usize = offset_of!(Own, parts);
pub(super) const BODIES: usize = offset_of!(Own, bodies);

pub(super) struct Shape {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) digest: &'static str,
    pub(super) fields: &'static [u16],
    pub(super) slots: &'static [(u16, usize, usize)],
}

pub(super) struct Twin {
    pub(super) code: usize,
    pub(super) own: *mut Own,
}

const LEA: u8 = 0x8d;
const LOAD: u8 = 0x8b;

impl Shape {
    fn code(&self, at: usize, own: usize) -> Option<Vec<u8>> {
        let from = base() + self.start;
        let len = self.end - self.start;
        let mut code = unsafe { std::slice::from_raw_parts(from as *const u8, len) }.to_vec();
        let mut shift = |field: u16, by: usize| {
            let field = field as usize;
            let old = i32::from_le_bytes(code[field..field + 4].try_into().unwrap());
            let new = i32::try_from(i64::from(old) + by as i64).ok()?;
            code[field..field + 4].copy_from_slice(&new.to_le_bytes());
            Some(())
        };
        for &field in self.fields {
            shift(field, from.wrapping_sub(at))?;
        }
        for &(field, target, slot) in self.slots {
            shift(field, (own + slot).wrapping_sub(base() + target))?;
        }
        for &(field, _, slot) in self.slots {
            if slot == BEGIN {
                let opcode = &mut code[field as usize - 2];
                if *opcode != LEA {
                    return None;
                }
                *opcode = LOAD;
            }
        }
        Some(code)
    }

    pub(super) fn twins(&self, count: usize) -> Option<Vec<Twin>> {
        if !unchanged(self.start, self.end, self.digest) {
            return None;
        }
        let page = pengvin_linux::mem::PAGE;
        let len = self.end - self.start;
        let stride = len.next_multiple_of(64);
        let codes = (stride * count).next_multiple_of(page);
        let owns = (size_of::<Own>() * count).next_multiple_of(page);
        let place = pengvin_linux::mem::near(base()..base() + IMAGE, codes + owns).ok()?;
        let at = place.as_ptr() as usize;
        let twins: Vec<Twin> = (0..count)
            .map(|index| Twin {
                code: at + stride * index,
                own: (at + codes + size_of::<Own>() * index) as *mut Own,
            })
            .collect();
        let written = twins.iter().all(|twin| {
            let Some(code) = self.code(twin.code, twin.own as usize) else {
                return false;
            };
            unsafe {
                ptr::copy_nonoverlapping(code.as_ptr(), twin.code as *mut u8, code.len());
                twin.own.write_bytes(0, 1);
            }
            true
        });
        if !written || pengvin_linux::mem::seal(place, codes).is_err() {
            pengvin_linux::mem::unmap_near(place);
            return None;
        }
        for twin in &twins {
            pengvin_probe::code(
                twin.code,
                len,
                base() + self.start,
                "the title's draw scan, one share",
            );
        }
        Some(twins)
    }
}
