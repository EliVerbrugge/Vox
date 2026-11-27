use vs_core::glam::{IVec3, Vec3};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayHit {
    /// The voxel that was hit.
    pub voxel: IVec3,
    /// Outward face normal of the hit face; `voxel + normal` is the empty cell in front of it.
    pub normal: IVec3,
    pub distance: f32,
}

/// Grid traversal (Amanatides & Woo DDA). `hit` decides whether a voxel stops the ray.
pub fn raycast(origin: Vec3, dir: Vec3, max_dist: f32, hit: impl Fn(IVec3) -> bool) -> Option<RayHit> {
    let dir = dir.normalize_or_zero();
    if dir == Vec3::ZERO {
        return None;
    }
    let mut voxel = origin.floor().as_ivec3();
    let step = IVec3::new(dir.x.signum() as i32, dir.y.signum() as i32, dir.z.signum() as i32);
    let t_delta = Vec3::new(1.0 / dir.x.abs(), 1.0 / dir.y.abs(), 1.0 / dir.z.abs());
    let first_t = |o: f32, v: i32, d: f32| {
        if d == 0.0 {
            f32::INFINITY
        } else if d > 0.0 {
            ((v + 1) as f32 - o) / d
        } else {
            (o - v as f32) / -d
        }
    };
    let mut t_max = Vec3::new(
        first_t(origin.x, voxel.x, dir.x),
        first_t(origin.y, voxel.y, dir.y),
        first_t(origin.z, voxel.z, dir.z),
    );
    let mut normal = IVec3::ZERO;
    let mut t = 0.0;

    while t <= max_dist {
        if hit(voxel) {
            return Some(RayHit { voxel, normal, distance: t });
        }
        let axis = if t_max.x < t_max.y {
            if t_max.x < t_max.z { 0 } else { 2 }
        } else if t_max.y < t_max.z {
            1
        } else {
            2
        };
        t = t_max[axis];
        t_max[axis] += t_delta[axis];
        voxel[axis] += step[axis];
        normal = IVec3::ZERO;
        normal[axis] = -step[axis];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_floor() {
        let h = raycast(Vec3::new(0.5, 5.5, 0.5), Vec3::NEG_Y, 10.0, |p| p.y <= 0).unwrap();
        assert_eq!(h.voxel, IVec3::new(0, 0, 0));
        assert_eq!(h.normal, IVec3::Y);
        assert!((h.distance - 4.5).abs() < 1e-4);
    }
}
