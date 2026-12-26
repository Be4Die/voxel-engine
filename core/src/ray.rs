//! Front-to-back lattice traversal in cell units. Ties are resolved X, Y, Z,
//! keeping adjacent cells face-connected for construction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit<T> {
    pub cell: [i32; 3],
    pub previous: Option<[i32; 3]>,
    pub value: T,
}
pub fn trace<T>(
    origin: [f32; 3],
    direction: [f32; 3],
    length: f32,
    mut at: impl FnMut([i32; 3]) -> Option<T>,
) -> Option<Hit<T>> {
    if !origin.into_iter().chain(direction).all(f32::is_finite)
        || !length.is_finite()
        || length < 0.
    {
        return None;
    }
    let mut previous = None;
    let mut cell = origin.map(|f| f.floor() as i32);
    let step = direction.map(|v| v.signum() as i32);
    let stride = direction.map(|d| d.abs().recip());
    let mut next: [f32; 3] = std::array::from_fn(|i| {
        if direction[i] == 0. {
            return f32::INFINITY;
        }
        let f = origin[i] - origin[i].floor();
        (if step[i] > 0 { 1. - f } else { f }) * stride[i]
    });
    loop {
        if let Some(value) = at(cell) {
            return Some(Hit {
                cell,
                previous,
                value,
            });
        }
        let mut i = usize::from(next[1] < next[0]);
        if next[2] < next[i] {
            i = 2;
        }
        if next[i] > length {
            return None;
        }
        previous = Some(cell);
        cell[i] = cell[i].checked_add(step[i])?;
        let t = next[i] + stride[i];
        if t <= next[i] {
            return None;
        }
        next[i] = t;
    }
}
#[test]
fn negative_boundary_and_limit() {
    let cast = |n| {
        trace([0., 2.2, -1.], [-1., 0., 0.], n, |p| {
            (p[0] == -17).then_some(7)
        })
    };
    assert!(cast(15.9).is_none());
    assert_eq!(
        cast(16.),
        Some(Hit {
            cell: [-17, 2, -1],
            previous: Some([-16, 2, -1]),
            value: 7
        })
    );
    assert!(trace([0.; 3], [0.; 3], 4., |_| None::<u8>).is_none());
}
