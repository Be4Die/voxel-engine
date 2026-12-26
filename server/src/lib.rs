//! SQLite backed chunk storage. The active layer overrides procedural terrain.
use engine_core::binary::{Reader, invalid};
use rusqlite::{Connection, OptionalExtension, Result, TransactionBehavior, params};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Layer {
    Base,
    Active,
}
pub struct Store {
    db: Connection,
}
pub struct Batch<'a>(rusqlite::Transaction<'a>);
impl Store {
    /// Open an existing database without applying schema or journal changes.
    pub fn read_only(path: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("BEGIN DEFERRED")?;
        Ok(Self { db })
    }
    pub fn open(path: &Path) -> Result<Self> {
        Self::new(Connection::open(path)?)
    }
    pub fn new(db: Connection) -> Result<Self> {
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
            PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS chunks(
                x INTEGER NOT NULL, z INTEGER NOT NULL, layer INTEGER NOT NULL CHECK(layer IN (0,1)),
                data BLOB NOT NULL CHECK(length(data)>0), PRIMARY KEY(x,z,layer)
            ) WITHOUT ROWID;")?;
        Ok(Self { db })
    }
    pub fn db(&self) -> &Connection {
        &self.db
    }
    pub fn batch(&mut self) -> Result<Batch<'_>> {
        Ok(Batch(self.db.transaction_with_behavior(
            TransactionBehavior::Immediate,
        )?))
    }
    pub fn load(&self, [x, z]: [i32; 2]) -> Result<Option<Vec<u8>>> {
        self.db
            .prepare_cached(
                "SELECT data FROM chunks WHERE x=? AND z=? ORDER BY layer DESC LIMIT 1",
            )?
            .query_row([x, z], |row| row.get(0))
            .optional()
    }
}
impl Batch<'_> {
    pub fn db(&self) -> &Connection {
        &self.0
    }
    pub fn save(&self, layer: Layer, [x, z]: [i32; 2], data: &[u8]) -> Result<()> {
        self.0.prepare_cached("INSERT INTO chunks VALUES (?,?,?,?) ON CONFLICT(x,z,layer) DO UPDATE SET data=excluded.data")?.execute(params![x,z,layer as u8,data])?;
        Ok(())
    }
    pub fn reset(&self, [x, z]: [i32; 2]) -> Result<()> {
        self.0
            .prepare_cached("DELETE FROM chunks WHERE x=? AND z=? AND layer=1")?
            .execute([x, z])?;
        Ok(())
    }
    pub fn commit(self) -> Result<()> {
        self.0.commit()
    }
}

/// Walk only the current entries of a 32x32 indexed region in physical order.
pub fn read_region(
    path: &Path,
    [rx, rz]: [i32; 2],
    mut visit: impl FnMut([i32; 2], &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut header = [0; 8192];
    f.read_exact(&mut header)?;
    let mut r = Reader(&header);
    let mut slots = Vec::new();
    for i in 0..1024 {
        let offset = u64::from(r.u32()?);
        let n = u64::from(r.u32()?);
        if offset == 0 && n == 0 {
            continue;
        }
        if offset < 8192 || n == 0 || n > 524288 || offset + n > len {
            return Err(invalid("invalid region index"));
        }
        let x = rx
            .checked_mul(32)
            .ok_or_else(|| invalid("region x overflow"))?
            + i % 32;
        let z = rz
            .checked_mul(32)
            .ok_or_else(|| invalid("region z overflow"))?
            + i / 32;
        slots.push((offset, n, [x, z]));
    }
    slots.sort_unstable();
    let mut end = 8192;
    let mut bytes = Vec::new();
    for (offset, n, pos) in slots {
        if offset < end {
            return Err(invalid("overlapping region entries"));
        }
        if offset != end {
            f.seek(SeekFrom::Start(offset))?;
        }
        bytes.resize(n as usize, 0);
        f.read_exact(&mut bytes)?;
        visit(pos, &bytes)?;
        end = offset + n;
    }
    Ok(())
}
#[test]
fn layers_and_transactions() {
    let mut s = Store::new(Connection::open_in_memory().unwrap()).unwrap();
    let key = [-33, 1];
    let b = s.batch().unwrap();
    b.save(Layer::Base, key, &[1]).unwrap();
    b.save(Layer::Active, key, &[2]).unwrap();
    b.commit().unwrap();
    s.batch().unwrap().reset(key).unwrap();
    assert_eq!(s.load(key).unwrap(), Some(vec![2]));
    let b = s.batch().unwrap();
    b.reset(key).unwrap();
    b.commit().unwrap();
    assert_eq!(s.load(key).unwrap(), Some(vec![1]));
}
pub mod transport;
