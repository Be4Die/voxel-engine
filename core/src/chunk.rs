//! Cubic sections with vertical runs contiguous in memory. Zero denotes empty space.
#[derive(Clone, Debug, Default)]
pub struct Section {
    data: Option<Box<[u8]>>,
    uniform: u8,
    occupied: usize,
}
impl Section {
    pub fn uniform(&self) -> Option<u8> {
        self.data.is_none().then_some(self.uniform)
    }
    pub fn occupied(&self) -> usize {
        self.occupied
    }
    pub fn dense(&self) -> Option<&[u8]> {
        self.data.as_deref()
    }
    #[inline]
    fn get(&self, i: usize) -> u8 {
        match &self.data {
            Some(d) => d[i],
            None => self.uniform,
        }
    }
    fn set(&mut self, i: usize, value: u8, volume: usize) -> bool {
        let old = self.get(i);
        if old == value {
            return false;
        }
        self.occupied = self.occupied + usize::from(value != 0) - usize::from(old != 0);
        if self.occupied == 0 {
            *self = Self::default();
        } else {
            self.data
                .get_or_insert_with(|| vec![self.uniform; volume].into_boxed_slice())[i] = value;
        }
        true
    }
    pub fn compact(&mut self) {
        if let Some(data) = &self.data
            && data.iter().all(|&x| x == data[0])
        {
            self.uniform = data[0];
            self.data = None;
        }
    }
}

#[derive(Clone, Debug)]
pub struct Chunk<const S: usize, const N: usize> {
    sections: [Section; N],
    dirty: u64,
}
impl<const S: usize, const N: usize> Default for Chunk<S, N> {
    fn default() -> Self {
        const {
            assert!(S > 0 && N > 0 && N <= 64);
        }
        Self {
            sections: std::array::from_fn(|_| Section::default()),
            dirty: 0,
        }
    }
}
impl<const S: usize, const N: usize> Chunk<S, N> {
    pub const HEIGHT: usize = S * N;
    pub const VOLUME: usize = S * S * Self::HEIGHT;
    pub const ALL: u64 = u64::MAX >> (64 - N);
    pub fn sections(&self) -> &[Section; N] {
        &self.sections
    }
    pub fn dirty_mask(&self) -> u64 {
        self.dirty
    }
    pub fn take_dirty(&mut self) -> u64 {
        std::mem::take(&mut self.dirty)
    }
    pub fn invalidate_all(&mut self) {
        self.dirty = Self::ALL;
    }
    pub fn invalidate(&mut self, y: usize) {
        if y >= Self::HEIGHT {
            return;
        }
        let bit = 1u64 << (y / S);
        self.dirty |= bit;
        if y.is_multiple_of(S) {
            self.dirty |= bit >> 1;
        }
        if y % S == S - 1 {
            self.dirty |= (bit << 1) & Self::ALL;
        }
    }
    pub fn compact(&mut self) {
        for s in &mut self.sections {
            s.compact()
        }
    }
    #[inline]
    pub fn get(&self, x: usize, y: usize, z: usize) -> u8 {
        if x >= S || y >= Self::HEIGHT || z >= S {
            return 0;
        }
        self.sections[y / S].get((x * S + z) * S + y % S)
    }
    /// Returns false for unchanged or out-of-range positions.
    #[inline]
    pub fn set(&mut self, x: usize, y: usize, z: usize, value: u8) -> bool {
        if x >= S || y >= Self::HEIGHT || z >= S {
            return false;
        }
        let changed = self.sections[y / S].set((x * S + z) * S + y % S, value, S * S * S);
        if changed {
            self.invalidate(y);
        }
        changed
    }
    #[expect(
        clippy::chunks_exact_to_as_chunks,
        reason = "S * H cannot be used as a const expression on stable Rust"
    )]
    pub fn from_columns(src: &[u8]) -> Option<Self> {
        if src.len() != Self::VOLUME {
            return None;
        }
        let mut result = Self::default();
        for (i, s) in result.sections.iter_mut().enumerate() {
            let first = src[i * S];
            let columns = src.chunks_exact(Self::HEIGHT).map(|c| &c[i * S..i * S + S]);
            if columns.clone().all(|c| c.iter().all(|&v| v == first)) {
                s.uniform = first;
                if first != 0 {
                    s.occupied = S * S * S;
                }
            } else {
                let mut data = vec![0; S * S * S].into_boxed_slice();
                for (col, from) in data.as_chunks_mut::<S>().0.iter_mut().zip(columns) {
                    col.copy_from_slice(from);
                }
                s.occupied = data.iter().map(|&v| usize::from(v != 0)).sum();
                s.data = Some(data);
            }
            if s.occupied > 0 {
                result.dirty |= 1 << i;
            }
        }
        Some(result)
    }
    #[expect(
        clippy::chunks_exact_to_as_chunks,
        reason = "S * H cannot be used as a const expression on stable Rust"
    )]
    pub fn write_columns(&self, dst: &mut [u8]) {
        assert_eq!(dst.len(), Self::VOLUME);
        for (i, c) in dst.chunks_exact_mut(Self::HEIGHT).enumerate() {
            for (p, s) in c.as_chunks_mut::<S>().0.iter_mut().zip(&self.sections) {
                if let Some(d) = &s.data {
                    p.copy_from_slice(&d[i * S..i * S + S]);
                } else {
                    p.fill(s.uniform);
                }
            }
        }
    }
}
#[test]
fn column_order_and_boundaries() {
    let mut src = vec![0; 3 * 4 * 4 * 4];
    for c in src.chunks_mut(12) {
        c[4..8].fill(5);
    }
    let mut chunk = Chunk::<4, 3>::from_columns(&src).unwrap();
    assert_eq!(chunk.take_dirty(), 2);
    assert_eq!(chunk.sections()[1].uniform(), Some(5));
    assert!(chunk.set(2, 7, 1, 0));
    assert_eq!(chunk.take_dirty(), 6);
    assert_eq!(chunk.sections()[1].occupied(), 63);
    src[(2 * 4 + 1) * 12 + 7] = 0;
    let mut dst = vec![0; src.len()];
    chunk.write_columns(&mut dst);
    assert_eq!(src, dst);
    assert!(chunk.set(2, 7, 1, 5));
    chunk.compact();
    assert_eq!(chunk.sections()[1].uniform(), Some(5));
    assert!(!chunk.set(4, 4, 0, 5));
}
