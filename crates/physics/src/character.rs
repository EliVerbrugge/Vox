use vs_core::Aabb;
use vs_core::bevy_ecs::prelude::*;
use vs_core::glam::Vec3;

use crate::StaticGeometry;

/// Kinematic box that collides with static geometry (players, enemies).
#[derive(Component, Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CharacterBody {
    /// Position of the bottom-centre of the box (the feet).
    pub position: Vec3,
    pub velocity: Vec3,
    pub half_extents: Vec3,
    pub grounded: bool,
}

impl CharacterBody {
    pub fn new(position: Vec3, half_extents: Vec3) -> Self {
        Self { position, velocity: Vec3::ZERO, half_extents, grounded: false }
    }

    pub fn aabb(&self) -> Aabb {
        let c = self.position + Vec3::Y * self.half_extents.y;
        Aabb::from_center_half(c, self.half_extents)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MoveResult {
    /// Which axes were blocked this move.
    pub blocked: [bool; 3],
}

/// Keeps characters from resting exactly on a surface, which would make overlap tests flicker.
const SKIN: f32 = 1e-3;

/// Move `body` by `velocity * dt`, sliding along static geometry one axis at a time.
pub fn move_and_slide(body: &mut CharacterBody, dt: f32, geo: &dyn StaticGeometry, scratch: &mut Vec<Aabb>) -> MoveResult {
    let delta = body.velocity * dt;
    let mut result = MoveResult::default();
    let mut aabb = body.aabb();

    scratch.clear();
    geo.solids_overlapping(aabb.swept(delta), scratch);

    // Y first so walking off a ledge and landing resolve before horizontal movement.
    for axis in [1usize, 0, 2] {
        let mut d = delta[axis];
        if d == 0.0 {
            continue;
        }
        for s in scratch.iter() {
            if !overlaps_other_axes(&aabb, s, axis) {
                continue;
            }
            if d > 0.0 && aabb.max[axis] <= s.min[axis] {
                d = d.min(s.min[axis] - aabb.max[axis] - SKIN);
            } else if d < 0.0 && aabb.min[axis] >= s.max[axis] {
                d = d.max(s.max[axis] - aabb.min[axis] + SKIN);
            }
        }
        if d != delta[axis] {
            result.blocked[axis] = true;
            body.velocity[axis] = 0.0;
        }
        let mut offset = Vec3::ZERO;
        offset[axis] = d;
        aabb = aabb.translated(offset);
    }

    body.grounded = result.blocked[1] && delta.y < 0.0;
    body.position = Vec3::new(aabb.center().x, aabb.min.y, aabb.center().z);
    result
}

fn overlaps_other_axes(a: &Aabb, b: &Aabb, axis: usize) -> bool {
    (0..3).filter(|&i| i != axis).all(|i| a.min[i] < b.max[i] && a.max[i] > b.min[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Floor;
    impl StaticGeometry for Floor {
        fn solids_overlapping(&self, _region: Aabb, out: &mut Vec<Aabb>) {
            out.push(Aabb::new(Vec3::new(-100.0, -1.0, -100.0), Vec3::new(100.0, 0.0, 100.0)));
        }
    }

    #[test]
    fn lands_on_floor() {
        let mut body = CharacterBody::new(Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.3, 0.9, 0.3));
        body.velocity = Vec3::new(1.0, -10.0, 0.0);
        let mut scratch = Vec::new();
        for _ in 0..60 {
            body.velocity.y -= 28.0 / 60.0;
            move_and_slide(&mut body, 1.0 / 60.0, &Floor, &mut scratch);
        }
        assert!(body.grounded);
        assert!(body.position.y.abs() < 0.01);
        assert!(body.position.x > 0.9);
    }
}
