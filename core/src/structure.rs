//! BSTR v1. Positions are block coordinates. Children use parent-relative offsets.
use crate::binary::{Reader, invalid};
use std::{collections::HashMap, io::Result};

#[derive(Default, Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Block {
    pub tag: u8,
    pub material: u16,
}
#[derive(Clone, Debug)]
pub struct Child {
    pub name: String,
    pub offset: [i32; 3],
    pub rotation: u8,
}
#[derive(Debug)]
pub struct Structure {
    size: [usize; 3],
    blocks: Vec<Block>,
    pub children: Vec<Child>,
}

impl Structure {
    pub fn new(size: [usize; 3]) -> Result<Self> {
        let n = size
            .into_iter()
            .try_fold(1usize, usize::checked_mul)
            .ok_or_else(|| invalid("volume overflow"))?;
        if !(1..=16_777_216).contains(&n) {
            return Err(invalid("invalid structure size"));
        }
        Ok(Self {
            size,
            blocks: vec![Block::default(); n],
            children: vec![],
        })
    }
    pub fn size(&self) -> [usize; 3] {
        self.size
    }
    pub fn block_mut(&mut self, [x, y, z]: [usize; 3]) -> Option<&mut Block> {
        let [w, h, d] = self.size;
        if x >= w || y >= h || z >= d {
            return None;
        }
        Some(&mut self.blocks[(x * h + y) * d + z])
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        if r.take(4)? != b"BSTR" || r.u32()? != 1 {
            return Err(invalid("expected BSTR v1"));
        }
        let size = [r.u32()?, r.u32()?, r.u32()?].map(|x| x as usize);
        let count = r.u32()? as usize;
        if count > r.0.len() / 3 || count > 16_777_216 {
            return Err(invalid("invalid palette length"));
        }
        let mut palette = Vec::with_capacity(count);
        for _ in 0..count {
            palette.push(Block {
                tag: r.u8()?,
                material: r.u16()?,
            });
        }
        let mut result = Self::new(size)?;
        let mut tail = &mut result.blocks[..];
        for _ in 0..r.u32()? {
            let n = r.u32()? as usize;
            if n == 0 {
                return Err(invalid("zero length run"));
            }
            let b = palette
                .get(r.u32()? as usize)
                .ok_or_else(|| invalid("unknown material"))?;
            tail.split_off_mut(..n)
                .ok_or_else(|| invalid("too many blocks"))?
                .fill(*b);
        }
        if !tail.is_empty() {
            return Err(invalid("not enough blocks"));
        }
        for _ in 0..r.u32()? {
            let n = r.u16()?;
            let name = r.string(n as usize)?.to_owned();
            let offset = [r.i32()?, r.i32()?, r.i32()?];
            let rotation = r.u8()?;
            if rotation > 3 {
                return Err(invalid("invalid child orientation"));
            }
            result.children.push(Child {
                name,
                offset,
                rotation,
            });
        }
        r.finish()?;
        Ok(result)
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = b"BSTR".to_vec();
        out.extend(1u32.to_le_bytes());
        for v in self.size {
            out.extend((v as u32).to_le_bytes());
        }
        let mut ids = HashMap::new();
        out.extend([0; 4]);
        for &b in &self.blocks {
            let id = ids.len() as u32;
            ids.entry(b).or_insert_with(|| {
                out.push(b.tag);
                out.extend(b.material.to_le_bytes());
                id
            });
        }
        out[20..24].copy_from_slice(&(ids.len() as u32).to_le_bytes());
        let index = out.len();
        out.extend([0; 4]);
        let mut runs = 0u32;
        for run in self.blocks.chunk_by(|a, b| a == b) {
            out.extend((run.len() as u32).to_le_bytes());
            out.extend(ids[&run[0]].to_le_bytes());
            runs += 1;
        }
        out[index..index + 4].copy_from_slice(&runs.to_le_bytes());
        out.extend(
            u32::try_from(self.children.len())
                .map_err(|_| invalid("too many children"))?
                .to_le_bytes(),
        );
        for c in &self.children {
            if c.rotation > 3 {
                return Err(invalid("invalid orientation"));
            }
            out.extend(
                u16::try_from(c.name.len())
                    .map_err(|_| invalid("name too long"))?
                    .to_le_bytes(),
            );
            out.extend(c.name.as_bytes());
            for v in c.offset {
                out.extend(v.to_le_bytes());
            }
            out.push(c.rotation);
        }
        Ok(out)
    }
    /// Resolve and validate the entire hierarchy before publishing any edits.
    pub fn place(
        &self,
        origin: [i32; 3],
        rotation: u8,
        library: &HashMap<String, Self>,
        mut set: impl FnMut([i32; 3], Block),
    ) -> Result<()> {
        let mut pending = vec![(self, origin, rotation % 4, 0)];
        let mut parts = Vec::new();
        let mut budget = 16_777_216usize;
        while let Some((s, o, r, depth)) = pending.pop() {
            if depth >= 64
                || s.blocks.len() > budget
                || parts.len() + pending.len() + s.children.len() > 65536
            {
                return Err(invalid("structure hierarchy exceeds limits"));
            }
            budget -= s.blocks.len();
            let [w, h, d] = s.size.map(|v| v as i32);
            let bounds = if r % 2 == 0 { [w, h, d] } else { [d, h, w] };
            for i in 0..3 {
                o[i].checked_add(bounds[i] - 1)
                    .ok_or_else(|| invalid("position overflow"))?;
            }
            parts.push((s, o, r));
            for c in s.children.iter().rev() {
                let next = library
                    .get(&c.name)
                    .ok_or_else(|| invalid("missing child structure"))?;
                let mut pos = o;
                for (p, delta) in pos.iter_mut().zip(c.offset) {
                    *p = p
                        .checked_add(delta)
                        .ok_or_else(|| invalid("offset overflow"))?;
                }
                pending.push((next, pos, (r + c.rotation % 4) % 4, depth + 1));
            }
        }
        for (s, [ox, oy, oz], r) in parts {
            let [w, h, d] = s.size;
            for (i, &b) in s.blocks.iter().enumerate() {
                if b.tag == 0 {
                    continue;
                }
                let (x, y, z) = (i / d / h, i / d % h, i % d);
                let (a, c) = match r {
                    1 => (z, w - 1 - x),
                    2 => (w - 1 - x, d - 1 - z),
                    3 => (d - 1 - z, x),
                    _ => (x, z),
                };
                set([ox + a as i32, oy + y as i32, oz + c as i32], b);
            }
        }
        Ok(())
    }
}
