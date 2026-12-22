use std::collections::BTreeMap;

use super::images::{restore_scc, save_scc};
use super::live::{Free, Set};
use super::*;
use crate::native::{PS_INPUT_ATTR0_VALID, PS_INPUT_ATTR1_VALID, PS_INPUT_FP16};

const AHEAD: usize = 24;
const TOGETHER: usize = 8;
const ROUND_MODE: u16 = 0x24;
const TOWARD_ZERO: u32 = 3;

const FIRST: u16 = 0;
const SECOND: u16 = 1;
const VALUE: u16 = 2;
const HALF_FIRST: u16 = 0x342;
const HALF_SECOND: u16 = 0x35a;

pub(super) type Key = (u8, u8);

pub(super) fn wanted(x: &Inst) -> Option<Key> {
    x.args.iter().find_map(|a| match *a {
        Arg::Attribute(index, chan, _) => Some((index, chan)),
        _ => None,
    })
}

fn covers_quads(x: &Inst, exec: Arg) -> Option<bool> {
    if !x.defs.iter().any(|d| d.sgpr() == Some(EXEC)) {
        return None;
    }
    Some(x.defs.contains(&exec) && (x.is(Format::Sop1, 9) || x.is(Format::Sop1, 10)))
}

fn wakes_quads(x: &Inst, exec: Arg) -> bool {
    const AND: [u16; 2] = [0x0e, 0x0f];
    const AND_NOT: [u16; 2] = [0x14, 0x15];
    const WHOLE: [u16; 2] = [0x09, 0x0a];
    const AND_SAVE: [u16; 2] = [0x24, 0x3c];
    if !x.defs.iter().any(|d| d.sgpr() == Some(EXEC)) {
        return false;
    }
    let Code::Console(code) = x.code else { return true };
    let stays = match x.format {
        Format::Vopc => true,
        Format::Sop2 if AND.contains(&code) => x.args.contains(&exec),
        Format::Sop2 if AND_NOT.contains(&code) => x.args[0] == exec,
        Format::Sop1 if WHOLE.contains(&code) => x.args[0] == exec,
        Format::Sop1 => AND_SAVE.contains(&code),
        _ => false,
    };
    !(stays && x.defs.contains(&exec))
}

fn rounding(x: &Inst, mode: Option<u32>) -> Option<u32> {
    if x.is(Format::Sopp, ROUND_MODE) {
        return Some(x.extra.0[0] >> 2 & 3);
    }
    if x.format == Format::Sopk && matches!(x.code, Code::Console(0x13 | 0x15)) {
        const MODE: u32 = 1;
        let register = x.extra.0[0];
        let (first, count) = (register >> 6 & 31, (register >> 11 & 31) + 1);
        if register & 63 != MODE || first >= 4 || first + count <= 2 {
            return mode;
        }
        let whole = first <= 2 && first + count >= 4;
        return x.args[0].constant().filter(|_| whole).map(|value| value >> (2 - first) & 3);
    }
    mode
}

pub(super) fn forward<T: Clone + PartialEq>(
    blocks: &[Block],
    start: T,
    step: impl Fn(&Inst, T) -> T,
    meet: impl Fn(T, T) -> T,
) -> Vec<Option<T>> {
    let mut entry: Vec<Option<T>> = vec![None; blocks.len()];
    entry[0] = Some(start);
    let mut again = true;
    while again {
        again = false;
        for b in 0..blocks.len() {
            let Some(value) = entry[b].clone() else { continue };
            let value = blocks[b].insts.iter().fold(value, |value, x| step(x, value));
            for &next in &blocks[b].next {
                let joined = match entry[next].clone() {
                    Some(had) => meet(had, value.clone()),
                    None => value.clone(),
                };
                if entry[next].as_ref() != Some(&joined) {
                    entry[next] = Some(joined);
                    again = true;
                }
            }
        }
    }
    entry
}

fn controls(program: &Program<'_>) -> Result<Vec<u32>, Refused> {
    let given = &program.options.ps_input_cntl;
    let mut controls: Vec<u32> = vec![];
    let mut whole = 0u32;
    for x in program.blocks.iter().flat_map(|b| &b.insts) {
        let Some((index, _)) = wanted(x) else { continue };
        for i in controls.len()..=index.into() {
            controls.push(given.get(i).copied().unwrap_or(i as u32));
        }
        if x.e64 {
            if given.get(usize::from(index)).is_some_and(|c| c & PS_INPUT_FP16 == 0) {
                return refuse(x.at, "a half read of an attribute given whole");
            }
            let high = x.args.iter().any(|a| matches!(a, Arg::Attribute(_, _, true)));
            controls[usize::from(index)] |= PS_INPUT_FP16 | PS_INPUT_ATTR0_VALID | u32::from(high) * PS_INPUT_ATTR1_VALID;
        } else if x.code != Code::Console(VALUE) {
            whole |= 1 << index;
        }
        if whole >> index & 1 != 0 && controls[usize::from(index)] & PS_INPUT_FP16 != 0 {
            return refuse(x.at, "an attribute read both whole and in halves");
        }
    }
    Ok(controls)
}

pub(crate) fn load(program: &mut Program<'_>) -> Result<(), Refused> {
    for x in program.blocks.iter().flat_map(|b| &b.insts) {
        if let Some((index, _)) = wanted(x)
            && index >= 32
        {
            return refuse(x.at, "an attribute past the ones the pipeline gives");
        }
    }
    program.interpolants = controls(program)?;
    if program.card == Card::Rdna2 {
        return Ok(());
    }
    let exec = program.exec();
    let lanes = program.lanes();
    let quads = forward(&program.blocks, false, |x, on| covers_quads(x, exec).unwrap_or(on), |a, b| a && b);
    let start = Some(u32::from(program.options.float_mode) >> 2 & 3);
    let modes = forward(&program.blocks, start, |x, mode| rounding(x, mode), |a, b| if a == b { a } else { None });
    let vectors = |set: &mut Set, x: &Inst| live::back_vector(set, x, false);
    let vector_lives = live::entries(&program.blocks, vectors);
    let lives = live::entries(&program.blocks, live::back);
    let held_scalars = program.taken_by_inputs();
    for b in 0..program.blocks.len() {
        let insts = std::mem::take(&mut program.blocks[b].insts);
        if !insts.iter().any(|x| wanted(x).is_some()) {
            program.blocks[b].insts = insts;
            continue;
        }
        let out_vectors = live::exits(&program.blocks, &vector_lives, b);
        let after = live::after(&insts, live::exits(&program.blocks, &lives, b), live::back);
        let mut held: BTreeMap<Key, (u16, usize)> = BTreeMap::new();
        let mut on = quads[b].unwrap_or(false);
        let mut mode = modes[b].unwrap_or(None);
        let mut out: Vec<Inst> = Vec::with_capacity(insts.len() * 2);
        for (i, x) in insts.iter().enumerate() {
            held.retain(|_, v| v.1 >= i);
            if let Some(key) = wanted(x)
                && !held.contains_key(&key)
            {
                let mut batch: Vec<Key> = vec![];
                for y in insts.iter().skip(i).take(AHEAD) {
                    if y.writes(M0) || wakes_quads(y, exec) || batch.len() == TOGETHER {
                        break;
                    }
                    if let Some(key) = wanted(y)
                        && !held.contains_key(&key)
                        && !batch.contains(&key)
                    {
                        batch.push(key);
                    }
                }
                let mut loads = vec![];
                for key in batch {
                    let end = insts.iter().rposition(|y| wanted(y) == Some(key)).unwrap_or(i);
                    let mut busy = out_vectors;
                    insts[i..].iter().flat_map(|y| &y.args).flat_map(Arg::vgprs).for_each(|r| busy.put(r));
                    insts[i..=end].iter().flat_map(|y| &y.defs).flat_map(Arg::vgprs).for_each(|r| busy.put(r));
                    held.values().for_each(|v| busy.put(v.0));
                    let Some(r) = (0..256).find(|&r| !busy.has(r)) else {
                        return refuse(x.at, "no vector register is free");
                    };
                    program.vgprs = program.vgprs.max(r + 1);
                    held.insert(key, (r, end));
                    let place = [u32::from(key.0) | u32::from(key.1) << 8, 0, 0];
                    loads.push(Inst::card(Format::LdsDirect, "lds_param_load", &[v(r, 1)], &[s(M0, 1)]).with(place).at(x.at));
                }
                if on {
                    out.extend(loads);
                } else {
                    let mut busy = after[i];
                    x.defs.iter().chain(&x.args).flat_map(Arg::sgprs).for_each(|r| busy.put(r));
                    let mut free = Free::new(&busy, &held_scalars, SGPRS);
                    let none = || Refused::At { at: x.at, what: "no scalar register is free".into() };
                    let save = free.mask(lanes).ok_or_else(none)?;
                    let kept = if busy.has(SCC) { Some(free.one().ok_or_else(none)?) } else { None };
                    if let Some(kept) = kept {
                        out.push(save_scc(kept).at(x.at));
                    }
                    out.push(mov(save, exec).at(x.at));
                    let whole = Code::Console(if lanes == 2 { 10 } else { 9 });
                    out.push(Inst::new(Format::Sop1, whole, &[exec, s(SCC, 1)], &[exec]).at(x.at));
                    out.extend(loads);
                    out.push(mov(exec, save).at(x.at));
                    if let Some(kept) = kept {
                        out.push(restore_scc(kept).at(x.at));
                    }
                    *program.notes.entry("attributes loaded outside whole quads").or_default() += 1;
                }
            }
            if wakes_quads(x, exec) {
                held.clear();
            }
            on = covers_quads(x, exec).unwrap_or(on);
            mode = rounding(x, mode);
            match wanted(x) {
                Some(key) => out.push(evaluate(x, held[&key].0, mode)?),
                None => out.push(x.clone()),
            }
        }
        program.blocks[b].insts = out;
    }
    Ok(())
}

fn evaluate(x: &Inst, r: u16, mode: Option<u32>) -> Result<Inst, Refused> {
    let from = v(r, 1);
    let to = x.defs[0];
    let Code::Console(code) = x.code else { return refuse(x.at, "an interpolation of another card") };
    let high = x.args.iter().any(|a| matches!(a, Arg::Attribute(_, _, true)));
    let inst = |name: &'static str, args: &[Arg], opsel: u8, clamp: bool| {
        let mods = Modifiers { opsel, clamp, ..Modifiers::default() };
        Inst::card(Format::Vinterp, name, &[to], args).with([mods.pack(), 0, 0]).at(x.at)
    };
    if !x.e64 {
        return Ok(match code {
            FIRST => inst("v_interp_p10_f32_inreg", &[from, x.args[0], from], 0, false),
            SECOND => inst("v_interp_p2_f32_inreg", &[from, x.args[0], to], 0, false),
            VALUE => {
                let lane = match x.args[0].constant() {
                    Some(2) => 0u32,
                    Some(0) => 1,
                    Some(1) => 2,
                    _ => return refuse(x.at, "an unknown vertex of an attribute"),
                };
                let quad = lane * 0x55;
                mov(to, from).with([0, 1 | quad << 1 | 0xf << 12 | 0xf << 16 | 1 << 21, 0]).at(x.at)
            }
            _ => return refuse(x.at, "an unknown interpolation"),
        });
    }
    let Some(mode) = mode else { return refuse(x.at, "a half interpolated under an unknown rounding") };
    let zero = mode == TOWARD_ZERO;
    if !zero && mode != 0 {
        return refuse(x.at, "a half interpolated under a directed rounding");
    }
    let old = x.extra.0[0];
    let opsel = (old >> 12 & 15) as u8;
    let clamp = old >> 22 & 1 != 0;
    match code {
        HALF_FIRST if opsel == 0 && !clamp => {
            let name = if zero { "v_interp_p10_rtz_f16_f32_inreg" } else { "v_interp_p10_f16_f32_inreg" };
            Ok(inst(name, &[from, x.args[0], from], if high { 5 } else { 0 }, false))
        }
        HALF_SECOND if opsel & 7 == 0 => {
            let name = if zero { "v_interp_p2_rtz_f16_f32_inreg" } else { "v_interp_p2_f16_f32_inreg" };
            Ok(inst(name, &[from, x.args[0], x.args[2]], u8::from(high) | opsel & 8, clamp))
        }
        _ => refuse(x.at, "a half interpolation form"),
    }
}
