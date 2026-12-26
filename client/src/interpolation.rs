//! Two authoritative samples per remote transform. Rendering cannot feed
//! interpolated values back into the authoritative timeline.
use glam::Vec3;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub position: Vec3,
    pub yaw: f32,
}

struct Segment {
    tick: u32,
    start: Pose,
    end: Pose,
    yaw_delta: f32,
}

#[derive(Default)]
pub struct Timeline {
    tracks: HashMap<u32, Segment>,
    tick: Option<u32>,
    elapsed: f32,
    duration: f32,
}
impl Timeline {
    pub fn snapshot(
        &mut self,
        tick: u32,
        tick_rate: f32,
        teleport: f32,
        samples: impl IntoIterator<Item = (u32, Pose)>,
    ) {
        let previous = self.tick.replace(tick).unwrap_or(tick);
        self.duration = (tick.wrapping_sub(previous) as f32 / tick_rate.max(1.)).min(0.1);
        self.elapsed = 0.;
        for (id, end) in samples {
            let start = self.tracks.get(&id).map_or(end, |old| {
                if old.end.position.distance_squared(end.position) > teleport * teleport {
                    end
                } else {
                    old.end
                }
            });
            self.tracks.insert(
                id,
                Segment {
                    tick,
                    start,
                    end,
                    yaw_delta: (end.yaw - start.yaw + 180.).rem_euclid(360.) - 180.,
                },
            );
        }
        self.tracks.retain(|_, s| s.tick == tick);
    }
    pub fn advance(&mut self, dt: f32) {
        self.elapsed = (self.elapsed + dt.max(0.)).min(self.duration);
    }
    pub fn sample(&self, id: u32) -> Option<Pose> {
        let s = self.tracks.get(&id)?;
        if self.elapsed >= self.duration {
            return Some(s.end);
        }
        let alpha = self.elapsed / self.duration;
        Some(Pose {
            position: s.start.position.lerp(s.end.position, alpha),
            yaw: s.start.yaw + s.yaw_delta * alpha,
        })
    }
}
#[test]
fn wrap_short_arc_teleport_and_despawn() {
    let mut t = Timeline::default();
    let a = Pose {
        position: Vec3::ZERO,
        yaw: 179.,
    };
    let b = Pose {
        position: Vec3::Y * 2.,
        yaw: -179.,
    };
    t.snapshot(u32::MAX, 60., 5., [(1, a), (2, a)]);
    t.snapshot(2, 60., 5., [(1, b)]);
    t.advance(0.025);
    assert_eq!(
        t.sample(1),
        Some(Pose {
            position: Vec3::Y,
            yaw: 180.
        })
    );
    assert_eq!(t.sample(2), None);
    let far = Pose {
        position: Vec3::Z * 64.,
        ..b
    };
    t.snapshot(5, 60., 5., [(1, far)]);
    assert_eq!(t.sample(1), Some(far));
}
