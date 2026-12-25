//! The sun at what a traced ray hits. Off screen the title looks it up in the farthest cascade, whose texels are 29 cm
//! wide and whose buildings are shells without window recesses. A recessed pane lies right at the title's bias limit
//! there, so its texels turn lit and shadowed in squares.
use std::borrow::Cow;

/// `buffer_load_dword` of the most the sloped bias may be, by cascade.
const CAP: u32 = 0xe030_1130;
/// The programs that shade a hit look the sun up three times, and no other does.
const LOOKUPS: usize = 3;
/// How far behind the load of the cap the lookup may be, in words.
const REACH: usize = 200;
/// A quarter of the sloped bias comes off the depth, in one `v_fmamk_f32` or as a factor on its own.
const QUARTER: u32 = 0x3e80_0000;
/// In the farthest cascade this adds up to 0.95 m to the bias, in the others under 6 cm.
const MORE: f32 = 1.25;

const SIGN: u32 = 1 << 31;
const LITERAL: u32 = 0xff;

fn first_is_literal(word: u32) -> bool {
    word & 0x1ff == LITERAL
}

/// `image_sample_c_lz`.
fn looks_up(word: u32) -> bool {
    word >> 26 == 0x3c && (word >> 18) & 0x7f == 0x2f
}

/// Whether the literal at `at` is the factor on the sloped bias, or the scale of the atlas, which comes first.
fn scales(words: &[u32], at: usize) -> bool {
    let [before, last] = [words[at - 2], words[at - 1]];
    match words[at] {
        // v_fmamk_f32
        w if w == QUARTER | SIGN => last >> 25 == 0x2c,
        // v_cndmask_b32 or v_mul_f32, then v_cndmask_b32 in its long form
        QUARTER => first_is_literal(last) && (matches!(last >> 25, 0x01 | 0x08) || before >> 16 == 0xd501),
        _ => false,
    }
}

/// Where a program that shades a hit looks the sun up. Empty for every other program.
pub(crate) fn lookups(code: &[u8]) -> Vec<usize> {
    let (raw, _) = code.as_chunks::<4>();
    let load = CAP.to_le_bytes();
    let caps: Vec<usize> = raw.iter().enumerate().filter_map(|(at, word)| (*word == load).then_some(at)).collect();
    if caps.len() == LOOKUPS { caps } else { Vec::new() }
}

pub(crate) fn even(code: &mut Cow<'_, [u8]>, caps: Vec<usize>) {
    let (raw, _) = code.as_chunks::<4>();
    let words: Vec<u32> = raw.iter().map(|word| u32::from_le_bytes(*word)).collect();
    for cap in caps {
        let near = cap + 2..words.len().min(cap + REACH);
        let Some(lookup) = near.clone().find(|&at| looks_up(words[at])) else { continue };
        let factors = || (near.start..lookup).rev().filter(|&at| scales(&words, at));
        let Some(at) = factors().find(|&at| words[at] & SIGN != 0).or_else(|| factors().next()) else { continue };
        let factor = MORE.to_bits() | words[at] & SIGN;
        code.to_mut()[4 * at..4 * at + 4].copy_from_slice(&factor.to_le_bytes());
    }
}
