//! Axis-separated kinematic collision against an integer grid.
//! All positions use the centre of the bottom face as their origin.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cells {
    /// Inclusive cell bounds.
    pub min: [i32; 3],
    pub max: [i32; 3],
}
impl Cells {
    pub fn any(self, mut solid: impl FnMut([i32; 3]) -> bool) -> bool {
        for y in self.min[1]..=self.max[1] {
            for z in self.min[2]..=self.max[2] {
                for x in self.min[0]..=self.max[0] {
                    if solid([x, y, z]) {
                        return true;
                    }
                }
            }
        }
        false
    }
}
impl Aabb {
    pub fn at([x, y, z]: [f32; 3], width: f32, height: f32) -> Self {
        let r = width * 0.5;
        Self {
            min: [x - r, y, z - r],
            max: [x + r, y + height, z + r],
        }
    }
    pub fn cells(self, margin: f32) -> Cells {
        Cells {
            min: self.min.map(|v| (v + margin).floor() as i32),
            max: self.max.map(|v| (v - margin).floor() as i32),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Controller<'a> {
    pub margin: f32,
    pub horizontal_step: f32,
    pub vertical_step: f32,
    pub climb_heights: &'a [f32],
    pub recover_height: u32,
    pub horizontal_bounds: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct Motion {
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub grounded: bool,
    pub width: f32,
    pub height: f32,
}

impl Controller<'_> {
    /// The grid must stay unchanged throughout a move. Consecutive substeps
    /// that cover the same cells reuse the previous collision result.
    pub fn move_and_slide(
        &self,
        body: &mut Motion,
        dt: f32,
        mut blocked: impl FnMut(Cells) -> bool,
    ) {
        let Motion {
            mut pos,
            mut vel,
            mut grounded,
            width,
            height,
        } = *body;
        let half = width * 0.5;
        let separation = self.margin * 2.;
        let mut last = None;
        let mut collision = |mut bounds: Aabb| {
            // The floor response holds the feet slightly above the surface.
            // Account for that offset at the head so an N-cell character
            // can pass through an N-cell opening. Keep thin hitboxes intact.
            if height.fract() == 0. {
                bounds.max[1] -= separation;
            }
            let cells = bounds.cells(self.margin);
            if let Some((prev, result)) = last
                && prev == cells
            {
                return result;
            }
            let hit = blocked(cells);
            last = Some((cells, hit));
            hit
        };
        let initial = Aabb::at(pos, width, height);
        if collision(initial) {
            for n in 1..=self.recover_height {
                let mut candidate = initial;
                candidate.min[1] += n as f32;
                candidate.max[1] += n as f32;
                if !collision(candidate) {
                    pos[1] += n as f32;
                    break;
                }
            }
        }

        for axis in [0, 2, 1] {
            let vertical = axis == 1;
            let max_step = if vertical {
                grounded = false;
                self.vertical_step
            } else {
                self.horizontal_step
            };
            let delta = vel[axis] * dt;
            let steps = ((delta.abs() / max_step).ceil() as u32).max(1);
            let step = delta / steps as f32;
            'advance: for _ in 0..steps {
                let prev = pos[axis];
                pos[axis] += step;
                if !collision(Aabb::at(pos, width, height)) {
                    continue;
                }
                if grounded {
                    for &rise in self.climb_heights {
                        let mut raised = pos;
                        raised[1] += rise;
                        if !collision(Aabb::at(raised, width, height)) {
                            pos = raised;
                            continue 'advance;
                        }
                    }
                }
                if vel[axis] > 0. {
                    let extent = if vertical { height } else { half };
                    pos[axis] = (pos[axis] + extent).floor() - extent - separation;
                    // Jumping in a tight passage must not push the feet
                    // below the floor and trigger penetration recovery.
                    if vertical {
                        pos[axis] = pos[axis].max(prev);
                    }
                } else if vel[axis] < 0. {
                    if vertical {
                        // Resolve from the previous top face to retain fractional heights.
                        pos[1] = (prev + height + self.margin).floor() - height + separation;
                        grounded = true;
                    } else {
                        pos[axis] = (pos[axis] - half).floor() + 1. + half + separation;
                    }
                }
                vel[axis] = 0.;
                break;
            }
        }
        for axis in [0, 2] {
            if pos[axis] < self.horizontal_bounds[0] + half {
                pos[axis] = self.horizontal_bounds[0] + half;
                vel[axis] = vel[axis].max(0.);
            }
            if pos[axis] > self.horizontal_bounds[1] - half {
                pos[axis] = self.horizontal_bounds[1] - half;
                vel[axis] = vel[axis].min(0.);
            }
        }
        body.pos = pos;
        body.vel = vel;
        body.grounded = grounded;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SLIDE: Controller = Controller {
        margin: 0.001,
        horizontal_step: 0.1,
        vertical_step: 0.5,
        climb_heights: &[1., 2.],
        recover_height: 3,
        horizontal_bounds: [-10., 10.],
    };
    fn body() -> Motion {
        Motion {
            pos: [0., 0., 0.],
            vel: [3., -1., 2.],
            grounded: true,
            width: 1.,
            height: 2.,
        }
    }
    #[test]
    fn exact_height_doorway_and_single_voxel_lintel() {
        for height in [4., 16.] {
            for clearance in [height, height - 1.] {
                let mut b = Motion {
                    pos: [-4., 0.002, 0.],
                    height,
                    width: 1.,
                    vel: [6., -1., 0.],
                    grounded: true,
                };
                SLIDE.move_and_slide(&mut b, 1., |cells| {
                    cells.min[1] < 0
                        || (cells.min[0] <= 0
                            && cells.max[0] >= 0
                            && cells.min[1] <= clearance as i32
                            && cells.max[1] >= clearance as i32)
                });
                assert_eq!(b.pos[0] > 1., clearance == height);
                assert!(b.grounded);
            }
        }
        let mut thin = Motion {
            height: 0.25,
            vel: [3., 0., 0.],
            grounded: false,
            ..body()
        };
        SLIDE.move_and_slide(&mut thin, 1., |c| {
            c.max[0] >= 1 && c.min[1] <= 0 && c.max[1] >= 0
        });
        assert!(thin.pos[0] < 0.5);
    }
    #[test]
    fn jumping_under_a_low_ceiling_keeps_the_feet_out_of_the_floor() {
        let mut b = Motion {
            pos: [0., 0.002, 0.],
            height: 16.,
            ..body()
        };
        for _ in 0..8 {
            for rise in [1., -1.] {
                b.vel = [0., rise, 0.];
                SLIDE.move_and_slide(&mut b, 1., |c| c.min[1] < 0 || c.max[1] >= 16);
                assert!((b.pos[1] - 0.002).abs() < 0.0001);
                assert_eq!(b.vel[1], 0.);
            }
            assert!(b.grounded);
        }
    }
    #[test]
    fn slide_along_wall_and_land() {
        let mut b = body();
        SLIDE.move_and_slide(&mut b, 1., |c| c.max[0] >= 2 || c.min[1] < 0);
        assert_eq!(b.vel, [0., 0., 2.]);
        assert!(b.grounded);
        assert_eq!(b.pos[0], 1.498);
        assert_eq!(b.pos[1], 0.002);
        assert!((b.pos[2] - 2.).abs() < 1e-5);
    }
    #[test]
    fn step_up_only_when_grounded() {
        for grounded in [false, true] {
            let mut b = body();
            b.grounded = grounded;
            SLIDE.move_and_slide(&mut b, 1., |c| {
                c.min[1] < 0 || (c.max[0] >= 2 && c.min[1] < 2)
            });
            assert_eq!(b.pos[1], if grounded { 2.002 } else { 0.002 });
            assert_eq!(b.vel[0], if grounded { 3. } else { 0. });
        }
    }
    #[test]
    fn recover_and_stop_at_negative_border() {
        let mut b = body();
        b.vel = [-100., 0., 0.];
        SLIDE.move_and_slide(&mut b, 1., |c| c.min[1] < 3);
        assert_eq!(b.pos, [-9.5, 3., 0.]);
        assert_eq!(b.vel, [0.; 3]);
    }
    #[test]
    fn stationary_box_queries_once() {
        let mut b = body();
        let mut calls = 0;
        SLIDE.move_and_slide(&mut b, 0., |c| {
            calls += 1;
            c.any(|_| false)
        });
        assert_eq!(calls, 1);
        assert_eq!(
            Aabb::at([-1., 0., 0.], 2., 1.).cells(0.001),
            Cells {
                min: [-2, 0, -1],
                max: [-1, 0, 0]
            }
        );
    }
}
