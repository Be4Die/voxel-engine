use engine_server::{Layer, Store, read_region};
use rusqlite::Connection;
use std::{fs, io, path::PathBuf};

struct Region(PathBuf);
impl Region {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("engine-region-{}.bin", std::process::id()));
        fs::File::create_new(&path).unwrap();
        Self(path)
    }
}
impl Drop for Region {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn slot(raw: &mut [u8], i: usize, offset: u32, length: u32) {
    raw[8 * i..8 * i + 4].copy_from_slice(&offset.to_le_bytes());
    raw[8 * i + 4..8 * i + 8].copy_from_slice(&length.to_le_bytes());
}

#[test]
fn region_index_order_holes_and_invalid_ranges() {
    let path = Region::new();
    let mut raw = vec![0; 8192];
    raw.extend(b"old1unused23");
    slot(&mut raw, 1023, 8195, 1);
    slot(&mut raw, 1, 8202, 2);
    fs::write(&path.0, &raw).unwrap();
    let mut seen = vec![];
    read_region(&path.0, [-2, -1], |pos, data| {
        seen.push((pos, data.to_vec()));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        seen,
        [([-33, -1], vec![b'1']), ([-63, -32], b"23".to_vec())]
    );
    let e = read_region(&path.0, [0, 0], |_, _| {
        Err(io::ErrorKind::Interrupted.into())
    })
    .unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    for origin in [[i32::MIN, 0], [0, i32::MAX]] {
        assert!(read_region(&path.0, origin, |_, _| Ok(())).is_err());
    }
    for (offset, n) in [
        (0, 1),
        (8191, 3),
        (8192, 0),
        (8203, 2),
        (8195, 1),
        (8201, 2),
        (u32::MAX, 2),
    ] {
        slot(&mut raw, 500, offset, n);
        fs::write(&path.0, &raw).unwrap();
        assert!(read_region(&path.0, [0, 0], |_, _| Ok(())).is_err());
    }
    fs::write(&path.0, &raw[..8191]).unwrap();
    assert!(read_region(&path.0, [0, 0], |_, _| Ok(())).is_err());
}

#[test]
fn failed_save_rolls_back_whole_batch_when_dropped() {
    let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
    let a = [i32::MIN, i32::MAX];
    let b = [i32::MAX, i32::MIN];
    let tx = store.batch().unwrap();
    tx.save(Layer::Base, a, b"base").unwrap();
    tx.save(Layer::Active, a, b"first").unwrap();
    tx.save(Layer::Active, a, b"second").unwrap();
    tx.commit().unwrap();
    {
        let tx = store.batch().unwrap();
        tx.reset(a).unwrap();
        tx.save(Layer::Active, b, b"new").unwrap();
        assert!(tx.save(Layer::Base, b, b"").is_err());
    }
    assert_eq!(store.load(a).unwrap().as_deref(), Some(&b"second"[..]));
    assert_eq!(store.load(b).unwrap(), None);
}
