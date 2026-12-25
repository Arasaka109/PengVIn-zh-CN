use std::collections::BTreeMap;
use crate::lane::maps::HashMap;

use super::flow::swap_values;
use super::graph::Graph;
use super::ir::*;
use super::pass::needed;
use crate::spirv::ShaderOptions;

pub(super) const BOUND_CHECKS: u32 = 9;
const FEWEST: usize = 3;

pub(super) fn after(f: &mut Func, bytes: V, offset: V) -> V {
    let used = f.u(Op::UMin, &[bytes, offset]);
    f.u(Op::ISub, &[bytes, used])
}

fn check(f: &Func, v: V) -> Option<(V, V, u32)> {
    let (offset, limit) = match f.op(v) {
        Op::UCmp(Cmp::Lt) => (f.args(v)[0], f.args(v)[1]),
        Op::UCmp(Cmp::Gt) => (f.args(v)[1], f.args(v)[0]),
        _ => return None,
    };
    let (top, last) = match f.op(limit) {
        Op::ISub => (f.args(limit)[0], f.constant(f.args(limit)[1])?),
        Op::IAdd => (f.args(limit)[0], f.constant(f.args(limit)[1])?.wrapping_neg()),
        _ => return None,
    };
    if f.op(top) != Op::UMax || f.constant(offset).is_some() {
        return None;
    }
    let &[bytes, least] = f.args(top) else { return None };
    f.is(least, last).then_some((offset, bytes, last))
}

pub(super) fn share(f: &mut Func, opts: &ShaderOptions) -> usize {
    if !opts.target.nvk_ir || !opts.target.tunes(BOUND_CHECKS) {
        return 0;
    }
    let live = needed(f, &Graph::of(f).order);
    let mut places: BTreeMap<(V, V), Vec<(V, u32)>> = BTreeMap::new();
    for (k, _) in live.iter().enumerate().filter(|&(_, &live)| live) {
        let v = V(k as u32);
        if let Some((offset, bytes, last)) = check(f, v) {
            places.entry((offset, bytes)).or_default().push((v, last));
        }
    }
    let mut swaps = HashMap::default();
    for ((offset, bytes), checks) in places {
        if checks.len() < FEWEST {
            continue;
        }
        let room = after(f, bytes, offset);
        for (old, last) in checks {
            let last = f.word(last);
            swaps.insert(old, f.b(Op::UCmp(Cmp::Lt), &[last, room]));
        }
    }
    if swaps.is_empty() {
        return 0;
    }
    swap_values(f, &swaps);
    swaps.len()
}
