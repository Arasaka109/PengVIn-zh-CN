use super::lower::LoweringCtx;
use super::ops::*;

pub const FRAME_WORD: u32 = super::TREE_FADE_WORD;
const TILE: usize = 0x84;
const TILE_LOAD: [u32; 2] = [0xe000_2000, 0x8006_0202];
const PER_BYTE: u32 = 0x3b80_0000;
const BELOW_ONE: u32 = 0x3f7f_ffff;

pub(super) struct Edits {
    rays: &'static [(usize, [u8; 2])],
    holds: &'static [(usize, u32, u8, u32)],
}

struct Program {
    id: u32,
    bytes: usize,
    edits: Edits,
}

const PROGRAMS: [Program; 6] = [
    Program {
        id: 0x8ca1_c13c,
        bytes: 10304,
        edits: Edits { rays: &[(0x1a74, [59, 43]), (0x1c0c, [9, 1]), (0x1da4, [9, 1]), (0x1f3c, [1, 25])], holds: &[] },
    },
    Program {
        id: 0x1f9c_dd18,
        bytes: 4032,
        edits: Edits { rays: &[(0x6e8, [37, 35]), (0x7cc, [9, 2]), (0x8b0, [9, 2]), (0x994, [2, 31])], holds: &[] },
    },
    Program {
        id: 0x3c96_0bd5,
        bytes: 6848,
        edits: Edits { rays: &[(0x6f4, [38, 37]), (0x800, [9, 2]), (0x90c, [9, 2]), (0xa18, [2, 33])], holds: &[] },
    },
    Program {
        id: 0xe958_f61e,
        bytes: 4928,
        edits: Edits { rays: &[(0x8a0, [46, 35]), (0x9c8, [22, 21]), (0xaf0, [22, 21]), (0xc18, [21, 31])], holds: &[] },
    },
    Program {
        id: 0xcccb_2005,
        bytes: 3264,
        edits: Edits { rays: &[], holds: &[(0x964, 0x7d0a_0680, 3, 1)] },
    },
    Program {
        id: 0x426a_2d24,
        bytes: 14528,
        edits: Edits { rays: &[], holds: &[(0x2b9c, 0xd401_0036, 64, BELOW_ONE), (0x3430, 0xd401_0008, 2, BELOW_ONE)] },
    },
];

pub fn varies(id: u32) -> bool {
    PROGRAMS.iter().any(|p| p.id == id)
}

pub(super) fn edits(id: u32, code: &[u8]) -> Option<&'static Edits> {
    let program = PROGRAMS.iter().find(|p| p.id == id)?;
    let word = |at: usize| code.get(at..at + 4).map(|w| u32::from_le_bytes(w.try_into().unwrap()));
    let rays = &program.edits.rays;
    let known = code.len() == program.bytes
        && (rays.is_empty() || word(TILE - 8) == Some(TILE_LOAD[0]) && word(TILE - 4) == Some(TILE_LOAD[1]))
        && rays.iter().all(|&(at, _)| word(at + 4) == Some(PER_BYTE))
        && program.edits.holds.iter().all(|&(at, first, ..)| word(at) == Some(first));
    known.then_some(&program.edits)
}

impl LoweringCtx<'_> {
    pub(super) fn raw_reflections(&mut self) {
        let Some(edits) = self.raw_reflections else { return };
        let at = self.at as usize;
        if at == TILE && !edits.rays.is_empty() {
            let tile = self.read_vgpr(2);
            let uint = self.b.ty_u32();
            let zero = self.b.const_u32(0);
            let kept = *self.raw_tile.get_or_insert_with(|| self.b.local_var_init(uint, zero));
            self.b.store(kept, tile);
        }
        if let Some(&(.., reg, value)) = edits.holds.iter().find(|hold| hold.0 == at) {
            let value = self.b.const_u32(value);
            let frame = self.raw_frame();
            self.raw_choice(frame, reg, value);
        }
        if let Some((attempt, &(_, regs))) = edits.rays.iter().enumerate().find(|(_, ray)| ray.0 == at)
            && let Some(tile) = self.raw_tile
        {
            let frame = self.raw_frame();
            let pair = self.random_pair(tile, frame, attempt as u32);
            for (reg, value) in regs.into_iter().zip(pair) {
                self.raw_choice(frame, reg, value);
            }
        }
    }

    fn raw_frame(&mut self) -> u32 {
        let b = &mut self.b;
        let uint = b.ty_u32();
        let pc = b.push_constants_var();
        b.add_interface_var(pc);
        let ptr = b.ty_ptr(SC_PUSH_CONSTANT, uint);
        let (zero, word) = (b.const_u32(0), b.const_u32(FRAME_WORD));
        let frame = b.access_chain(ptr, pc, &[zero, word]);
        b.load(uint, frame)
    }

    fn raw_choice(&mut self, frame: u32, reg: u8, value: u32) {
        let own = self.read_vgpr(reg);
        let b = &mut self.b;
        let (uint, boolean) = (b.ty_u32(), b.ty_bool());
        let zero = b.const_u32(0);
        let raw = b.emit_res(OP_I_NOT_EQUAL, boolean, &[frame, zero]);
        let value = b.emit_res(OP_SELECT, uint, &[raw, value, own]);
        self.write_vgpr(reg, value);
    }

    fn random_pair(&mut self, tile: u32, frame: u32, attempt: u32) -> [u32; 2] {
        let lane = self.load_local_invocation_index();
        let b = &mut self.b;
        let (uint, float) = (b.ty_u32(), b.ty_f32());
        let tile = b.load(uint, tile);
        let attempt = b.const_u32(attempt << 16);
        let lane = b.emit_res(OP_BITWISE_OR, uint, &[lane, attempt]);
        let (scale, step, half) = (b.const_u32(1_664_525), b.const_u32(1_013_904_223), b.const_u32(16));
        let mut v = [tile, lane, frame].map(|word| {
            let word = b.emit_res(OP_I_MUL, uint, &[word, scale]);
            b.emit_res(OP_I_ADD, uint, &[word, step])
        });
        for round in 0..2 {
            for (to, a, c) in [(0, 1, 2), (1, 2, 0), (2, 0, 1)] {
                let product = b.emit_res(OP_I_MUL, uint, &[v[a], v[c]]);
                v[to] = b.emit_res(OP_I_ADD, uint, &[v[to], product]);
            }
            if round == 0 {
                v = v.map(|word| {
                    let high = b.emit_res(OP_SHIFT_RIGHT_LOGICAL, uint, &[word, half]);
                    b.emit_res(OP_BITWISE_XOR, uint, &[word, high])
                });
            }
        }
        let (low, unit) = (b.const_u32(8), b.const_f32(1.0 / 65536.0));
        [v[0], v[1]].map(|word| {
            let bits = b.emit_res(OP_SHIFT_RIGHT_LOGICAL, uint, &[word, low]);
            let value = b.emit_res(OP_CONVERT_U_TO_F, float, &[bits]);
            let value = b.emit_res(OP_F_MUL, float, &[value, unit]);
            b.bitcast(uint, value)
        })
    }
}
