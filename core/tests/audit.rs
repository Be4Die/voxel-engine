use engine_core::{
    binary::{pack, unpack},
    chunk::Chunk,
    model::Model,
    structure::{Block, Child, Structure},
};
use std::collections::HashMap;

#[test]
fn literal_boundaries_and_partial_streams() {
    // The pair of equal bytes at the literal boundary must not absorb the next run.
    let mut raw = (0..126).collect::<Vec<u8>>();
    raw.extend([200, 200]);
    let mut expected = vec![127];
    expected.extend(&raw);
    raw.extend([42; 130]);
    expected.extend([255, 42, 1, 42, 42]);
    let mut encoded = vec![];
    pack(&raw, &mut encoded);
    assert_eq!(encoded, expected);
    let mut output = vec![0; raw.len()];
    for end in 0..encoded.len() {
        assert!(unpack(&encoded[..end], &mut output).is_err());
    }
    unpack(&encoded, &mut output).unwrap();
    assert_eq!(raw, output);
    encoded.extend([128, 0]);
    assert!(unpack(&encoded, &mut output).is_err());
}

#[test]
fn all_mask_bits_and_unit_sections() {
    let mut c = Chunk::<1, 64>::default();
    for y in 0..64 {
        assert!(c.set(0, y, 0, 250));
        let bit = 1u64 << y;
        assert_eq!(c.take_dirty(), bit | (bit << 1) | (bit >> 1));
        assert!(!c.set(0, y, 0, 250));
        assert_eq!(c.take_dirty(), 0);
    }
    c.compact();
    assert!(c.sections().iter().all(|s| s.uniform() == Some(250)));
    c.invalidate_all();
    assert_eq!(c.take_dirty(), u64::MAX);
    assert!(!c.set(0, usize::MAX, 0, 1));
    assert_eq!(c.take_dirty(), 0);
}

#[test]
fn compare_non_power_of_two_chunk_against_dense_storage() {
    type C = Chunk<3, 5>;
    let mut c = C::default();
    let mut raw = vec![0; C::VOLUME];
    let mut seed = 193u32;
    for step in 0..4096 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let i = seed as usize % raw.len();
        let value = (seed >> 30) as u8;
        let (x, y, z) = (i / 45, i % 15, i / 15 % 3);
        assert_eq!(c.get(x, y, z), raw[i]);
        assert_eq!(c.set(x, y, z, value), raw[i] != value);
        raw[i] = value;
        if step % 31 == 0 {
            c.compact();
            let mut out = vec![0; raw.len()];
            c.write_columns(&mut out);
            assert_eq!(out, raw);
            c = C::from_columns(&raw).unwrap();
            for (s, section) in c.sections().iter().enumerate() {
                let occupied = raw
                    .iter()
                    .enumerate()
                    .filter(|&(i, &v)| i % 15 / 3 == s && v != 0)
                    .count();
                assert_eq!(section.occupied(), occupied);
            }
        }
    }
}

#[test]
fn entity_rejects_bad_names_lengths_and_trailing_bytes() {
    let entity = b"VOXB\x01\x01\x02\x01\x01\x00\x00\x00\x01\x01a\x02\x00abcd";
    let m = Model::parse(entity).unwrap();
    assert_eq!(m.clips[0].frames().collect::<Vec<_>>(), [b"ab", b"cd"]);
    for end in 0..entity.len() {
        assert!(Model::parse(&entity[..end]).is_err());
    }
    for (i, v) in [
        (4, 2),
        (5, 2),
        (6, 0),
        (12, 0),
        (13, 255),
        (14, 255),
        (15, 0),
        (16, 255),
    ] {
        let mut bad = *entity;
        bad[i] = v;
        assert!(Model::parse(&bad).is_err());
    }
    let mut bad = entity.to_vec();
    bad.push(0);
    assert!(Model::parse(&bad).is_err());
}

fn branch() -> Structure {
    let mut s = Structure::new([2, 1, 3]).unwrap();
    *s.block_mut([1, 0, 0]).unwrap() = Block {
        tag: 7,
        material: 65535,
    };
    s.children.push(Child {
        name: "leaf".into(),
        offset: [-1, 2, -3],
        rotation: 3,
    });
    s
}

#[test]
fn malformed_structure_and_failed_placement_never_publish_edits() {
    let s = branch();
    let bytes = s.encode().unwrap();
    for end in 0..bytes.len() {
        assert!(Structure::parse(&bytes[..end]).is_err());
    }
    // Two palette entries. First run starts at byte 34.
    for (i, v) in [
        (8, 0),
        (20, 255),
        (34, 0),
        (34, 7),
        (38, 2),
        (bytes.len() - 1, 4),
    ] {
        let mut bad = bytes.clone();
        bad[i] = v;
        assert!(Structure::parse(&bad).is_err());
    }
    let mut library = HashMap::new();
    let fail = |_, _| panic!("partially published structure");
    assert!(s.place([0; 3], 0, &library, fail).is_err());
    library.insert("leaf".into(), branch());
    assert!(s.place([0; 3], 0, &library, fail).is_err());
    library.insert("leaf".into(), Structure::new([1; 3]).unwrap());
    for x in [i32::MIN, i32::MAX] {
        assert!(s.place([x, 0, 0], 0, &library, fail).is_err());
    }
}
