//! Direct wallet cash injection ported over ABI v1.1 `Memory` and `MemoryExt::run_guarded`.

use pengvin_mod::{Host, LogLevel};
use pengvin_mod::hooks::Memory;

const CASH_ITEM: u32 = 0x7C40_7083;
const WALLET_BUCKET: u32 = 0x96F2_DE61;
const LIMIT: i64 = 2_000_000_000;

const RVA_ENTITY: usize = 0x50A_B0D0;
const RVA_READY: usize = 0x012_9270;
const RVA_DEFINITION: usize = 0x333_8D40;
const RVA_WALK: usize = 0x2EB_7360;
const RVA_LOOKUP: usize = 0x2EB_6CA0;
const RVA_COPY: usize = 0x08D_04C0;
const RVA_DESTROY: usize = 0x000_4380;
const RVA_BALANCE: usize = 0x0B7_C9E0;
const RVA_PLAYER: usize = 0xAB5_6E38;

#[repr(C, align(16))]
struct Callback {
    data: *mut CashLookup,
    padding: [u64; 9],
    invoke: extern "win64" fn(*const *mut CashLookup, u64, u32) -> u32,
    copy: usize,
    destroy: usize,
}

struct CashLookup {
    mem: Memory,
    lookup_addr: usize,
    item: Option<u64>,
}

fn read<const N: usize>(mem: &Memory, at: u64) -> Option<[u8; N]> {
    let mut bytes = [0u8; N];
    mem.read(at as usize, &mut bytes).then_some(bytes)
}

extern "win64" fn find_cash(data: *const *mut CashLookup, element: u64, variant: u32) -> u32 {
    // SAFETY: the title passes the address of the callback payload constructed in `add`.
    let scan = unsafe { &mut **data };
    let Some(list) = read::<8>(&scan.mem, element + 8).map(u64::from_le_bytes) else {
        return 1;
    };
    let Some(count) = read::<2>(&scan.mem, element + 16).map(u16::from_le_bytes) else {
        return 1;
    };
    if list != 0 && count != 0 {
        // SAFETY: verified entry point on the supported build, running on the title's script thread.
        let item = unsafe {
            scan.mem
                .call_win64(
                    scan.lookup_addr,
                    &[list, u64::from(count), u64::from(CASH_ITEM), u64::from(variant)],
                )
                .unwrap_or(0)
        };
        if item != 0 {
            scan.item = Some(item);
            return 0;
        }
    }
    1
}

fn verify(mem: &Memory, base: usize) -> bool {
    [
        (RVA_ENTITY, [0x48, 0x83, 0xec, 0x28, 0xe8, 0x17, 0x00, 0x00]),
        (RVA_READY, [0x48, 0x89, 0xd0, 0x48, 0x85, 0xd2, 0x74, 0x0a]),
        (RVA_DEFINITION, [0x56, 0x48, 0x8b, 0x05, 0x58, 0xe8, 0x87, 0x07]),
        (RVA_WALK, [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec]),
        (RVA_LOOKUP, [0x56, 0x57, 0x66, 0x85, 0xd2, 0x74, 0x6d, 0x0f]),
        (RVA_COPY, [0x48, 0x85, 0xc9, 0x74, 0x08, 0xc5, 0xf8, 0x10]),
        (RVA_DESTROY, [0xc3, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]),
        (RVA_BALANCE, [0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x05, 0x4d]),
    ]
    .into_iter()
    .all(|(rva, bytes)| read::<8>(mem, (base + rva) as u64) == Some(bytes))
}

pub(crate) fn add(host: Host, amount: i64) -> Result<(i64, i64), &'static str> {
    if amount < 1 {
        return Err("Wallet amount must be positive");
    }
    adjust(host, amount)
}

pub(crate) fn remove(host: Host, amount: i64) -> Result<(i64, i64), &'static str> {
    if amount < 1 {
        return Err("Wallet amount must be positive");
    }
    adjust(host, -amount)
}

fn adjust(host: Host, delta: i64) -> Result<(i64, i64), &'static str> {
    let base = host.title_base();
    let mem = host.memory();
    if base == 0 || !verify(&mem, base) {
        return Err("Wallet unsupported on this build");
    }

    let player = read::<8>(&mem, (base + RVA_PLAYER) as u64)
        .map(u64::from_le_bytes)
        .filter(|&address| address != 0)
        .ok_or("Wallet player unavailable")?;
    let handle = read::<4>(&mem, player + 0x9c)
        .map(u32::from_le_bytes)
        .filter(|&handle| handle != 0)
        .ok_or("Wallet owner handle unavailable")?;

    // SAFETY: verified entry points on the supported build, running in the title's script context.
    let ped = unsafe { mem.call_win64(base + RVA_ENTITY, &[u64::from(handle)]) }
        .map_err(|_| "Wallet owner handle did not resolve")?;
    if ped == 0 {
        return Err("Wallet owner handle did not resolve");
    }

    // SAFETY: verified balance query on the script thread.
    let before = unsafe { mem.call_win64(base + RVA_BALANCE, &[]) }
        .map(|v| v as i64)
        .map_err(|_| "Wallet unavailable")?;
    if before < 0 {
        return Err("Wallet has no cash item");
    }
    if delta > 0 && before >= LIMIT {
        return Err("Wallet is full");
    }

    let id = read::<4>(&mem, ped + 0xc)
        .map(u32::from_le_bytes)
        .ok_or("Wallet owner data unreadable")?;
    let storage = read::<8>(&mem, ped + 0x10)
        .map(u64::from_le_bytes)
        .ok_or("Wallet owner data unreadable")?;
    // SAFETY: verified inventory readiness check on the script thread.
    let is_ready = unsafe { mem.call_win64(base + RVA_READY, &[u64::from(id), storage]) }
        .map_err(|_| "Wallet inventory is still loading")?;
    if (is_ready as u32) == 0 {
        return Err("Wallet inventory is still loading");
    }

    // SAFETY: verified currency bucket lookup on the script thread.
    let currency = unsafe { mem.call_win64(base + RVA_DEFINITION, &[u64::from(WALLET_BUCKET)]) }
        .map_err(|_| "Wallet unavailable")?;
    if currency == 0 {
        return Err("Wallet unavailable");
    }

    let mut scan = CashLookup {
        mem,
        lookup_addr: base + RVA_LOOKUP,
        item: None,
    };
    let mut callback = Callback {
        data: &raw mut scan,
        padding: [0; 9],
        invoke: find_cash,
        copy: base + RVA_COPY,
        destroy: base + RVA_DESTROY,
    };
    // SAFETY: verified inventory walker on the script thread with live stack `callback`.
    unsafe {
        mem.call_win64(
            base + RVA_WALK,
            &[ped, currency, std::ptr::from_mut(&mut callback) as u64],
        )
    }
    .map_err(|_| "Wallet has no cash item")?;

    let item = scan.item.ok_or("Wallet has no cash item")?;
    let def = read::<8>(&mem, item + 0x38)
        .map(u64::from_le_bytes)
        .ok_or("Wallet item unavailable")?;
    if read::<4>(&mem, def + 8).map(u32::from_le_bytes) != Some(CASH_ITEM) {
        return Err("Wallet item validation failed");
    }
    let quantity = read::<8>(&mem, item + 0x18)
        .map(i64::from_le_bytes)
        .ok_or("Wallet item unavailable")?;
    if !(0..=before).contains(&quantity) {
        return Err("Wallet balance validation failed");
    }

    let change = if delta > 0 {
        delta.min(LIMIT - before)
    } else {
        delta.max(-quantity)
    };
    if change == 0 {
        return Err("Wallet is empty");
    }
    let expected = before + change;
    let updated = quantity + change;
    let address = (item + 0x18) as usize;
    if !address.is_multiple_of(8) || !mem.is_readable(address, 8) {
        return Err("Wallet write failed");
    }

    // Fault-guarded atomic compare-exchange: a concurrent title write makes the CAS fail cleanly,
    // and an unwritable/unmapped page is caught by `run_guarded`.
    let written = host
        .memory_ext()
        .run_guarded(|| {
            let mut observed = quantity;
            // SAFETY: aligned quantity field of the live, validated cash item, under host fault guard.
            unsafe {
                std::arch::asm!(
                    "lock cmpxchg qword ptr [{address}], {updated}",
                    address = in(reg) address,
                    updated = in(reg) updated,
                    inout("rax") observed,
                    options(nostack),
                );
            }
            observed == quantity
        })
        .unwrap_or(false);
    if !written {
        return Err("Wallet write failed");
    }

    // SAFETY: verified balance query on the script thread.
    let after = unsafe { mem.call_win64(base + RVA_BALANCE, &[]) }
        .map(|v| v as i64)
        .map_err(|_| "Wallet change unconfirmed")?;
    if after != expected {
        host.log(
            LogLevel::Warn,
            &format!("wallet balance differed after write: before={before} expected={expected} after={after}"),
        );
        return Err("Wallet change unconfirmed");
    }
    Ok((before, after))
}
