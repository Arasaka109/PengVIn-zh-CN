//! `nativeInit` / `nativePush64` / `nativeCall`: one call being built per thread, up to 32
//! argument cells and 16 result cells, as ViceHook's SDK marshals them.

pub const MAX_ARGS: usize = 32;
pub const RESULT_CELLS: usize = 16;

#[repr(C, align(16))]
pub struct Builder {
    hash: u64,
    args: [u64; MAX_ARGS],
    argc: usize,
    /// More arguments were pushed than fit: the call would see the wrong ones, so it is not made.
    overflow: bool,
    result: [u64; RESULT_CELLS],
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    pub const fn new() -> Self {
        Self { hash: 0, args: [0; MAX_ARGS], argc: 0, overflow: false, result: [0; RESULT_CELLS] }
    }

    pub fn init(&mut self, hash: u64) {
        self.hash = hash;
        self.args = [0; MAX_ARGS];
        self.argc = 0;
        self.overflow = false;
    }

    pub fn push(&mut self, cell: u64) {
        match self.args.get_mut(self.argc) {
            Some(slot) => {
                *slot = cell;
                self.argc += 1;
            }
            None => self.overflow = true,
        }
    }

    /// Makes the call through `invoke`; the result cells are zero when it is refused,
    /// faults or is not made. The cells stay valid until the next call on this thread.
    pub fn call(&mut self, invoke: impl FnOnce(u64, &[u64]) -> Option<[u64; RESULT_CELLS]>) -> &mut [u64; RESULT_CELLS] {
        self.result = [0; RESULT_CELLS];
        if !self.overflow
            && let Some(cells) = invoke(self.hash, &self.args[..self.argc])
        {
            self.result = cells;
        }
        &mut self.result
    }

    pub fn overflowed(&self) -> bool {
        self.overflow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(seen: &mut Vec<(u64, Vec<u64>)>) -> impl FnOnce(u64, &[u64]) -> Option<[u64; 16]> + '_ {
        move |hash, args| {
            seen.push((hash, args.to_vec()));
            let mut out = [0; 16];
            out[0] = args.iter().sum();
            out[15] = 0xFF;
            Some(out)
        }
    }

    #[test]
    fn a_call_sees_the_hash_and_the_cells_pushed_since_init() {
        let mut b = Builder::new();
        let mut seen = Vec::new();
        b.init(0xAA);
        b.push(1);
        b.push(2);
        let result = *b.call(record(&mut seen));
        assert_eq!(seen, [(0xAA, vec![1, 2])]);
        assert_eq!((result[0], result[15]), (3, 0xFF), "all 16 result cells come back");
        b.init(0xBB);
        b.call(record(&mut seen));
        assert_eq!(seen[1], (0xBB, vec![]), "init starts a new argument list");
    }

    #[test]
    fn thirty_two_cells_are_passed_and_a_thirty_third_stops_the_call() {
        let cases = [(32, Some(32)), (33, None)];
        for (pushed, want) in cases {
            let mut b = Builder::new();
            let mut seen = Vec::new();
            b.init(1);
            for i in 0..pushed {
                b.push(i);
            }
            let result = *b.call(record(&mut seen));
            assert_eq!(seen.first().map(|(_, args)| args.len()), want, "{pushed} pushed");
            if want.is_none() {
                assert_eq!(result, [0; 16], "a call not made returns zero cells");
            }
        }
    }

    #[test]
    fn a_refused_call_clears_the_last_result() {
        let mut b = Builder::new();
        let mut seen = Vec::new();
        b.init(1);
        b.push(5);
        b.call(record(&mut seen));
        b.init(2);
        let result = *b.call(|_, _| None);
        assert_eq!(result, [0; 16]);
    }
}
