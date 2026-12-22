pub fn jump(at: usize, to: usize) -> Option<[u8; 5]> {
    let rel = i32::try_from(to as i64 - (at as i64 + 5)).ok()?;
    let [a, b, c, d] = rel.to_le_bytes();
    Some([0xe9, a, b, c, d])
}

const INSTRUCTION: usize = 15;

pub fn place_near(what: &str, at: usize, bytes: &[u8]) -> Option<usize> {
    place_near_reaching(what, at..at + INSTRUCTION, bytes)
}

pub fn place_near_reaching(
    what: &str,
    reach: std::ops::Range<usize>,
    bytes: &[u8],
) -> Option<usize> {
    let at = reach.start;
    let place = pengvin_linux::mem::near(reach, bytes.len()).ok()?;
    // SAFETY: a fresh mapping of ours, writable and at least `bytes.len()` long.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), place.as_ptr(), bytes.len()) };
    if let Err(error) = pengvin_linux::mem::seal(place, bytes.len()) {
        tracing::error!(%error, "near: memory near the title could not be sealed");
        pengvin_linux::mem::unmap_near(place);
        return None;
    }
    pengvin_probe::code(place.as_ptr() as usize, bytes.len().next_multiple_of(pengvin_linux::mem::PAGE), at, what);
    Some(place.as_ptr() as usize)
}

pub unsafe fn emit_near_stub(
    what: &str,
    at: usize,
    build: impl FnOnce(usize) -> Option<Vec<u8>>,
) -> Option<[u8; 5]> {
    emit_near_stub_reaching(what, at, at..at + 5, build)
}

pub fn emit_near_stub_reaching(
    what: &str,
    at: usize,
    reach: std::ops::Range<usize>,
    build: impl FnOnce(usize) -> Option<Vec<u8>>,
) -> Option<[u8; 5]> {
    let reach = reach.start.min(at)..reach.end.max(at + 5);
    let stubs = stubs();
    let stub = stubs.take(&reach)?;
    let body = build(stub).filter(|body| body.len() <= STUB_ROOM);
    let used = body.as_ref().map_or(0, Vec::len);
    let made = body.and_then(|body| Some((jump(at, stub)?, body))).and_then(|(jmp, body)| {
        stubs.write(stub, &body).ok()?;
        Some(jmp)
    });
    stubs.keep(stub, if made.is_some() { used } else { 0 });
    if made.is_some() {
        pengvin_probe::code(stub, used, at, what);
    }
    made
}

const STUB_ROOM: usize = 4096;
const STUB_BLOCK: usize = 128 << 10;
const STUB_ALIGN: usize = 64;

struct Block {
    base: usize,
    used: usize,
}

struct Stubs(pengvin_probe::Mutex<Vec<Block>>);

#[cfg(not(test))]
fn stubs() -> &'static Stubs {
    static STUBS: Stubs = Stubs(pengvin_probe::Mutex::new(Vec::new()));
    &STUBS
}

#[cfg(test)]
fn stubs() -> &'static Stubs {
    thread_local!(static STUBS: &'static Stubs = Box::leak(Box::new(Stubs(pengvin_probe::Mutex::new(Vec::new())))));
    STUBS.with(|stubs| *stubs)
}

impl Stubs {
    fn blocks(&self) -> pengvin_probe::MutexGuard<'_, Vec<Block>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn take(&self, reach: &std::ops::Range<usize>) -> Option<usize> {
        let reaches = |block: &Block| {
            let end = block.base + STUB_BLOCK;
            reach.end.max(end) - reach.start.min(block.base) < 1 << 31
        };
        let mut blocks = self.blocks();
        let free = blocks.iter().position(|block| STUB_BLOCK - block.used >= STUB_ROOM && reaches(block));
        let slot = match free {
            Some(slot) => slot,
            None => {
                let place = pengvin_linux::mem::near(reach.clone(), STUB_BLOCK).ok()?;
                if let Err(error) = pengvin_linux::mem::seal(place, STUB_BLOCK) {
                    tracing::error!(%error, "near: memory for the title's stubs could not be sealed");
                    pengvin_linux::mem::unmap_near(place);
                    return None;
                }
                blocks.push(Block { base: place.as_ptr() as usize, used: 0 });
                blocks.len() - 1
            }
        };
        let block = &mut blocks[slot];
        let stub = block.base + block.used;
        block.used += STUB_ROOM;
        Some(stub)
    }

    fn write(&self, stub: usize, body: &[u8]) -> std::io::Result<()> {
        let _blocks = self.blocks();
        unsafe { pengvin_linux::mem::patch(stub, body.len(), |code| code.copy_from_slice(body)) }
    }

    fn keep(&self, stub: usize, used: usize) {
        let mut blocks = self.blocks();
        if let Some(block) = blocks.iter_mut().find(|block| block.base + block.used == stub + STUB_ROOM) {
            block.used = stub - block.base + used.next_multiple_of(STUB_ALIGN);
        }
    }
}

/// Builds a page of code within reach of `at` and `reach`, followed by a page of data that stays
/// writable and starts zeroed, so the code can jump through slots changed later by one store.
/// `build` gets the code's and the data's addresses. Answers both; nothing is ever given back.
pub fn emit_near_with_data(
    what: &str,
    at: usize,
    reach: std::ops::Range<usize>,
    build: impl FnOnce(usize, usize) -> Option<Vec<u8>>,
) -> Option<(usize, usize)> {
    let page = pengvin_linux::mem::PAGE;
    let reach = reach.start.min(at)..reach.end.max(at + 5);
    let place = pengvin_linux::mem::near(reach, 2 * page).ok()?;
    let code = place.as_ptr() as usize;
    let made = build(code, code + page)
        .filter(|body| body.len() <= page)
        .and_then(|body| {
            // SAFETY: the fresh mapping above, writable and two pages long, which nothing runs yet.
            unsafe { std::ptr::copy_nonoverlapping(body.as_ptr(), place.as_ptr(), body.len()) };
            pengvin_linux::mem::seal(place, page).ok()
        });
    match made {
        Some(()) => {
            pengvin_probe::code(code, page, at, what);
            Some((code, code + page))
        }
        None => {
            pengvin_linux::mem::unmap_near(place);
            None
        }
    }
}

pub fn absolute_jump(to: usize) -> [u8; 14] {
    let mut jump = [0; 14];
    jump[..2].copy_from_slice(&[0xff, 0x25]);
    jump[6..].copy_from_slice(&to.to_le_bytes());
    jump
}

/// # Safety
/// The image is mapped at `base` for `size` bytes and can be written before it runs.
pub unsafe fn redirect_calls(
    base: usize,
    size: usize,
    calls: &[(usize, usize, usize)],
) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};

    let mut sites = Vec::with_capacity(calls.len());
    for &(site, original, target) in calls {
        let expected = (site + 5 <= size && original < size)
            .then(|| jump(base + site, base + original))
            .flatten()
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "call outside the title image"))?;
        let at = base + site;
        let mut expected = expected;
        expected[0] = 0xe8;
        // SAFETY: this five-byte instruction is inside the idle image.
        if unsafe { (at as *const [u8; 5]).read() } != expected {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("unexpected title call at RVA {site:#x}"),
            ));
        }
        sites.push((at, expected, target));
    }

    let mut patches = Vec::with_capacity(sites.len());
    for (at, expected, target) in sites {
        // SAFETY: prepare a thunk reachable from the checked call.
        let mut replacement =
            unsafe { emit_near_stub("a redirected call's jump", at, |_| Some(absolute_jump(target).to_vec())) }
                .ok_or_else(|| Error::other("no space for a title call thunk"))?;
        replacement[0] = 0xe8;
        patches.push((at, expected, replacement));
    }

    for (i, &(at, _, replacement)) in patches.iter().enumerate() {
        // SAFETY: the title call is still idle.
        if let Err(error) = unsafe {
            pengvin_linux::mem::patch(at, replacement.len(), |bytes| {
                bytes.copy_from_slice(&replacement)
            })
        } {
            for &(site, original, _) in patches[..=i].iter().rev() {
                // SAFETY: restoring checked instructions in the idle image.
                if let Err(restore) = unsafe {
                    pengvin_linux::mem::patch(site, original.len(), |bytes| {
                        bytes.copy_from_slice(&original)
                    })
                } {
                    tracing::error!(site, %restore, "could not restore a title call");
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping(at: usize) -> Option<(usize, String)> {
        std::fs::read_to_string("/proc/self/maps")
            .unwrap()
            .lines()
            .find_map(|line| {
                let mut fields = line.split_whitespace();
                let (lo, hi) = fields.next()?.split_once('-')?;
                let (lo, hi) = (
                    usize::from_str_radix(lo, 16).ok()?,
                    usize::from_str_radix(hi, 16).ok()?,
                );
                (lo..hi)
                    .contains(&at)
                    .then(|| (lo, fields.next().unwrap_or_default().to_owned()))
            })
    }

    #[test]
    fn a_stub_is_built_at_its_own_address_sealed_and_reached_by_the_jump() {
        let at = pengvin_linux::mem::code(&[0xc3; 16]).unwrap().as_ptr() as usize;
        let mut built_at = 0;
        // SAFETY: nothing runs the code at `at`, and the jump is not installed.
        let jmp = unsafe {
            emit_near_stub("test", at, |stub| {
                built_at = stub;
                Some(vec![0xb8, 7, 0, 0, 0, 0xc3]) // mov eax, 7; ret
            })
        }
        .expect("memory within reach");
        assert_eq!(Some(jmp), jump(at, built_at));
        assert_eq!(
            pengvin_linux::mem::query(built_at).unwrap().reservation.owner,
            pengvin_linux::mem::Owner::Ours
        );
        assert_eq!(
            mapping(built_at).unwrap().1,
            "r-xp",
            "read and execute, not writable"
        );
        // SAFETY: the sealed stub above, a function of no arguments.
        let seven = unsafe { std::mem::transmute::<usize, extern "C" fn() -> u32>(built_at)() };
        assert_eq!(seven, 7);
        let mut second = 0;
        // SAFETY: as above.
        unsafe {
            emit_near_stub("test", at, |stub| {
                second = stub;
                Some(vec![0xc3])
            })
        }
        .unwrap();
        assert_eq!(second, built_at + STUB_ALIGN, "stubs share their pages");
    }

    #[test]
    fn a_stub_that_is_not_built_leaves_its_room() {
        let at = 0x20_0000_0000usize;
        let mut asked = [0; 3];
        for (asked, body) in asked.iter_mut().zip([None, Some(2 * pengvin_linux::mem::PAGE), Some(1)]) {
            // SAFETY: nothing is written anywhere.
            let made = unsafe {
                emit_near_stub("test", at, |stub| {
                    *asked = stub;
                    body.map(|len| vec![0x90; len])
                })
            };
            assert_eq!(made.is_some(), body == Some(1));
        }
        assert_eq!(asked[0], asked[1]);
        assert_eq!(asked[1], asked[2]);
    }

    #[test]
    fn code_with_data_is_sealed_reached_and_reads_its_writable_slot() {
        let at = pengvin_linux::mem::code(&[0xc3; 16]).unwrap().as_ptr() as usize;
        let (code, data) = emit_near_with_data("test", at, at..at + 5, |code, data| {
            // mov rax, [rip + data - (code + 7)]; ret
            let rel = i32::try_from(data as i64 - (code as i64 + 7)).ok()?;
            let mut c = vec![0x48, 0x8b, 0x05];
            c.extend(rel.to_le_bytes());
            c.push(0xc3);
            Some(c)
        })
        .expect("memory within reach");
        assert!(jump(at, code).is_some());
        assert_eq!(mapping(code).unwrap().1, "r-xp");
        assert_eq!(mapping(data).unwrap().1, "rw-p");
        // SAFETY: the sealed code above, a function of no arguments reading the slot at `data`.
        let read = unsafe { std::mem::transmute::<usize, extern "C" fn() -> u64>(code) };
        assert_eq!(read(), 0, "the data page starts zeroed");
        for value in [42, 7] {
            // SAFETY: the data page stays writable and is ours.
            unsafe { (data as *mut u64).write_volatile(value) };
            assert_eq!(read(), value);
        }
        assert!(emit_near_with_data("test", at, at..at + 5, |_, _| None).is_none());
    }

    #[test]
    fn placed_bytes_are_within_reach_and_read_only() {
        let at = pengvin_linux::mem::code(&[0xc3; 16]).unwrap().as_ptr() as usize;
        let bytes: Vec<u8> = (0..40).collect();
        let place = place_near("test", at, &bytes).expect("memory within reach");
        assert!(jump(at, place).is_some());
        assert_eq!(mapping(place).unwrap().1, "r-xp");
        assert_eq!(
            // SAFETY: `place` holds the sealed, readable copy of `bytes` made above.
            unsafe { std::slice::from_raw_parts(place as *const u8, bytes.len()) },
            bytes
        );
    }
}
