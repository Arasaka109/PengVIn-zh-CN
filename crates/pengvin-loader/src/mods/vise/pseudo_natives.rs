//! Synthetic `VISE::*` pseudo-native registry (`VISE::_SHOW_HINT` routed to
//! `Draw2d` corner toasts, plus UTF-8 text-label storage).

use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use super::INVALID;

const MAX_TEXT_LABELS: usize = 4096;
const MAX_RETIRED_LABELS: usize = 512;
const MAX_TEXT_BYTES: usize = 4096;
const DEFAULT_HINT_SECS: f32 = 4.0;
const MIN_HINT_SECS: f32 = 0.1;
const MAX_HINT_SECS: f32 = 60.0;

const fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

pub(crate) const HASH_SET_TEXT_LABEL: u64 = fnv1a_64(b"VISE::_SET_TEXT_LABEL");
pub(crate) const HASH_CLEAR_TEXT_LABEL: u64 = fnv1a_64(b"VISE::_CLEAR_TEXT_LABEL");
pub(crate) const HASH_GET_TEXT_LABEL: u64 = fnv1a_64(b"VISE::_GET_TEXT_LABEL");
/// Canonical ASCII tag `"VISEHNT1"`.
pub(crate) const HASH_SHOW_HINT: u64 = 0x5649_5345_484E_5431;

const ALL_PSEUDO_NATIVES: [(&str, u64); 4] = [
    ("VISE::_SET_TEXT_LABEL", HASH_SET_TEXT_LABEL),
    ("VISE::_CLEAR_TEXT_LABEL", HASH_CLEAR_TEXT_LABEL),
    ("VISE::_GET_TEXT_LABEL", HASH_GET_TEXT_LABEL),
    ("VISE::_SHOW_HINT", HASH_SHOW_HINT),
];

pub(crate) fn resolve_pseudo(name: &str) -> Option<u64> {
    ALL_PSEUDO_NATIVES
        .iter()
        .find_map(|&(entry, hash)| (entry == name).then_some(hash))
}

#[cfg(test)]
pub(crate) fn is_pseudo(hash: u64) -> bool {
    ALL_PSEUDO_NATIVES.iter().any(|&(_, h)| h == hash)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HintRecord {
    pub id: i32,
    pub formatted: String,
    pub duration_secs: f32,
}

pub(crate) type HintCallback = Arc<dyn Fn(&HintRecord) + Send + Sync>;

#[derive(Default)]
struct TextLabelStore {
    active: HashMap<u32, Box<CStr>>,
    retired: VecDeque<Box<CStr>>,
}

impl TextLabelStore {
    fn retire(&mut self, old: Box<CStr>) {
        if self.retired.len() >= MAX_RETIRED_LABELS {
            self.retired.pop_front();
        }
        self.retired.push_back(old);
    }

    fn set(&mut self, label: u32, value: CString) -> bool {
        if !self.active.contains_key(&label) && self.active.len() >= MAX_TEXT_LABELS {
            return false;
        }
        if let Some(prev) = self.active.insert(label, value.into_boxed_c_str()) {
            self.retire(prev);
        }
        true
    }

    fn clear(&mut self, label: u32) -> bool {
        if let Some(prev) = self.active.remove(&label) {
            self.retire(prev);
            true
        } else {
            false
        }
    }

    fn get_bytes(&self, label: u32) -> Option<&[u8]> {
        self.active.get(&label).map(|s| s.to_bytes())
    }
}

#[derive(Default)]
pub(crate) struct PseudoState {
    text_labels: RwLock<TextLabelStore>,
    next_hint_id: Mutex<i32>,
    on_hint: Mutex<Option<HintCallback>>,
}

static GLOBAL: LazyLock<PseudoState> = LazyLock::new(PseudoState::default);

pub(crate) fn global() -> &'static PseudoState {
    &GLOBAL
}

unsafe fn read_c_text(ptr: usize) -> Option<String> {
    if ptr == 0 || !crate::title_read::is_readable(ptr, 1) {
        return None;
    }
    let mut bytes = Vec::new();
    for offset in 0..MAX_TEXT_BYTES {
        let addr = ptr.checked_add(offset)?;
        if !crate::title_read::is_readable(addr, 1) {
            return None;
        }
        // SAFETY: `addr` was verified readable via `is_readable`.
        let b = unsafe { (addr as *const u8).read() };
        if b == 0 {
            return std::str::from_utf8(&bytes).ok().map(ToOwned::to_owned);
        }
        bytes.push(b);
    }
    None
}

impl PseudoState {
    pub(crate) fn register_hint_callback(&self, cb: Option<HintCallback>) {
        *self.on_hint.lock().unwrap_or_else(|e| e.into_inner()) = cb;
    }

    pub(crate) fn dispatch(
        &self,
        hash: u64,
        args: &[u64],
        ret: &mut [u64; 4],
    ) -> Option<Result<u32, i32>> {
        match hash {
            HASH_SET_TEXT_LABEL => {
                if args.len() < 2 {
                    return Some(Err(INVALID));
                }
                let label = args[0] as u32;
                let Some(text) = (unsafe { read_c_text(args[1] as usize) }) else {
                    return Some(Err(INVALID));
                };
                let Ok(cstr) = CString::new(text) else {
                    return Some(Err(INVALID));
                };
                let ok = self
                    .text_labels
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .set(label, cstr);
                ret[0] = u64::from(ok);
                Some(Ok(1))
            }
            HASH_CLEAR_TEXT_LABEL => {
                if args.is_empty() {
                    return Some(Err(INVALID));
                }
                let ok = self
                    .text_labels
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear(args[0] as u32);
                ret[0] = u64::from(ok);
                Some(Ok(1))
            }
            HASH_GET_TEXT_LABEL => {
                if args.len() < 3 {
                    return Some(Err(INVALID));
                }
                let label = args[0] as u32;
                let out_ptr = args[1] as usize;
                let cap = args[2] as usize;
                if out_ptr == 0 || cap == 0 || cap > MAX_TEXT_BYTES + 1 {
                    return Some(Err(INVALID));
                }
                let guard = self.text_labels.read().unwrap_or_else(|e| e.into_inner());
                let Some(bytes) = guard.get_bytes(label) else {
                    ret[0] = 0;
                    return Some(Ok(1));
                };
                let copy_len = bytes.len().min(cap - 1);
                let mut buf = Vec::with_capacity(copy_len + 1);
                buf.extend_from_slice(&bytes[..copy_len]);
                buf.push(0);
                if !crate::title_read::write(out_ptr, &buf) {
                    return Some(Err(INVALID));
                }
                ret[0] = copy_len as u64;
                Some(Ok(1))
            }
            HASH_SHOW_HINT => {
                if args.len() < 2 {
                    return Some(Err(INVALID));
                }
                let title = if args[0] == 0 {
                    String::new()
                } else {
                    match unsafe { read_c_text(args[0] as usize) } {
                        Some(s) => s,
                        None => return Some(Err(INVALID)),
                    }
                };
                let body = if args[1] == 0 {
                    String::new()
                } else {
                    match unsafe { read_c_text(args[1] as usize) } {
                        Some(s) => s,
                        None => return Some(Err(INVALID)),
                    }
                };
                let raw_secs = args
                    .get(2)
                    .map_or(DEFAULT_HINT_SECS, |&bits| f32::from_bits(bits as u32));
                let duration_secs = if raw_secs.is_finite() && raw_secs > 0.0 {
                    raw_secs.clamp(MIN_HINT_SECS, MAX_HINT_SECS)
                } else {
                    DEFAULT_HINT_SECS
                };
                let formatted = match (title.is_empty(), body.is_empty()) {
                    (false, false) => format!("{title}: {body}"),
                    (false, true) => title,
                    (true, false) => body,
                    (true, true) => String::new(),
                };
                let id = {
                    let mut next = self.next_hint_id.lock().unwrap_or_else(|e| e.into_inner());
                    *next = next.wrapping_add(1).max(1);
                    *next
                };
                let record = HintRecord {
                    id,
                    formatted,
                    duration_secs,
                };
                let cb = self.on_hint.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(cb) = cb {
                    cb(&record);
                }
                ret[0] = id as u32 as u64;
                Some(Ok(1))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_labels_and_show_hint_dispatch_cleanly() {
        let state = PseudoState::default();
        let val = CString::new("Hello VISE").unwrap();
        let mut ret = [0u64; 4];

        assert_eq!(
            state.dispatch(HASH_SET_TEXT_LABEL, &[0x1234, val.as_ptr() as u64], &mut ret),
            Some(Ok(1))
        );
        assert_eq!(ret[0], 1);

        let mut buf = [0u8; 32];
        assert_eq!(
            state.dispatch(
                HASH_GET_TEXT_LABEL,
                &[0x1234, buf.as_mut_ptr() as u64, buf.len() as u64],
                &mut ret
            ),
            Some(Ok(1))
        );
        assert_eq!(ret[0], 10);
        assert_eq!(&buf[..10], b"Hello VISE");

        assert_eq!(state.dispatch(HASH_CLEAR_TEXT_LABEL, &[0x1234], &mut ret), Some(Ok(1)));
        assert_eq!(ret[0], 1);

        let seen: Arc<Mutex<Vec<HintRecord>>> = Arc::default();
        let seen_cb = Arc::clone(&seen);
        state.register_hint_callback(Some(Arc::new(move |rec| {
            seen_cb.lock().unwrap().push(rec.clone());
        })));
        let title = CString::new("Tip").unwrap();
        let body = CString::new("Press F4").unwrap();
        assert_eq!(
            state.dispatch(
                HASH_SHOW_HINT,
                &[title.as_ptr() as u64, body.as_ptr() as u64, 2.5f32.to_bits() as u64],
                &mut ret
            ),
            Some(Ok(1))
        );
        assert_eq!(ret[0], 1);
        let got = seen.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].formatted, "Tip: Press F4");
        assert_eq!(got[0].duration_secs, 2.5);
    }
}
