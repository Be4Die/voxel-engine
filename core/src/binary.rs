use std::io::{Error, ErrorKind, Result};
pub fn invalid(message: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, message)
}

/// Little-endian reader. Variable-sized fields borrow the original allocation.
pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        self.0
            .split_off(..n)
            .ok_or_else(|| ErrorKind::UnexpectedEof.into())
    }
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(*self.take(N)?.first_chunk().unwrap())
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }
    pub fn string(&mut self, n: usize) -> Result<&'a str> {
        std::str::from_utf8(self.take(n)?).map_err(|_| invalid("invalid UTF-8"))
    }
    pub fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid("unexpected trailing data"))
        }
    }
}

/// Decode the 7-bit count + repeat flag stream used in CHNK. Require an exact fit.
pub fn unpack(input: &[u8], mut dst: &mut [u8]) -> Result<()> {
    let mut r = Reader(input);
    while !r.0.is_empty() {
        let ctrl = r.u8()?;
        let n = (ctrl as usize & 127) + 1;
        let part = dst
            .split_off_mut(..n)
            .ok_or_else(|| invalid("run exceeds output length"))?;
        if ctrl & 128 != 0 {
            part.fill(r.u8()?)
        } else {
            part.copy_from_slice(r.take(n)?)
        }
    }
    if !dst.is_empty() {
        return Err(invalid("incomplete stream"));
    }
    Ok(())
}

pub fn pack(mut src: &[u8], out: &mut Vec<u8>) {
    fn repeats(s: &[u8]) -> bool {
        s.len() >= 3 && s[0] == s[1] && s[1] == s[2]
    }
    while !src.is_empty() {
        let limit = src.len().min(128);
        let mut n = 1;
        if repeats(src) {
            n = 3;
            while n < limit && src[n] == src[0] {
                n += 1;
            }
            out.extend_from_slice(&[128 | (n - 1) as u8, src[0]]);
        } else {
            while n < limit && !repeats(&src[n..]) {
                n += 1;
            }
            out.push((n - 1) as u8);
            out.extend_from_slice(&src[..n]);
        }
        src = &src[n..];
    }
}
#[test]
fn runs() {
    for len in [0, 1, 2, 3, 127, 128, 129, 130, 131, 256, 1345] {
        for mask in [0, 1, 7, 255] {
            let src: Vec<u8> = (0..len).map(|i| ((i * i) >> 3) as u8 & mask).collect();
            let mut out = vec![];
            pack(&src, &mut out);
            let mut got = vec![0; len];
            unpack(&out, &mut got).unwrap();
            assert_eq!(got, src);
            assert!(unpack(&out, &mut vec![0; len + 1]).is_err());
            if len > 0 {
                assert!(unpack(&out, &mut got[1..]).is_err());
            }
        }
    }
}
