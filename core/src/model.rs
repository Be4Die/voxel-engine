use crate::binary::{Reader, invalid};
use std::io::Result;

#[derive(Debug)]
pub struct Clip<'a> {
    pub name: &'a str,
    frames: &'a [u8],
    volume: usize,
}
impl<'a> Clip<'a> {
    pub fn frames(&self) -> std::slice::ChunksExact<'a, u8> {
        self.frames.chunks_exact(self.volume)
    }
}

#[derive(Debug)]
pub struct Model<'a> {
    pub size: [u8; 3],
    pub pivot: [u8; 3],
    pub entity: bool,
    pub clips: Vec<Clip<'a>>,
}
impl<'a> Model<'a> {
    /// Only clip descriptors are allocated. All voxel frames borrow the file.
    pub fn parse(file: &'a [u8]) -> Result<Self> {
        let mut r = Reader(file);
        if r.take(5)? != b"VOXB\x01" {
            return Err(invalid("expected VOXB v1"));
        }
        let entity = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(invalid("unknown model type")),
        };
        let size: [u8; 3] = r.array()?;
        let pivot = r.array()?;
        let volume = size.map(usize::from).iter().product::<usize>();
        let count = if entity { r.u8()? } else { 1 };
        if volume == 0 || count == 0 {
            return Err(invalid("empty model"));
        }
        let mut clips = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let name = if entity {
                let n = r.u8()?;
                r.string(n as usize)?
            } else {
                "default"
            };
            let frames = r.u16()?;
            if frames == 0 {
                return Err(invalid("empty animation"));
            }
            let bytes = volume
                .checked_mul(frames as usize)
                .ok_or_else(|| invalid("clip too large"))?;
            clips.push(Clip {
                name,
                volume,
                frames: r.take(bytes)?,
            });
        }
        r.finish()?;
        Ok(Self {
            size,
            pivot,
            entity,
            clips,
        })
    }
}
#[test]
fn short_files() {
    let valid = b"VOXB\x01\0\x01\x01\x01\0\0\0\x01\0\x02";
    for i in 0..valid.len() {
        assert!(Model::parse(&valid[..i]).is_err());
    }
    assert_eq!(
        Model::parse(valid).unwrap().clips[0].frames().next(),
        Some(&[2][..])
    );
}
