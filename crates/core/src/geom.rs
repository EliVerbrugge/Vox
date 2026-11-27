use glam::Vec3;

/// Axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    pub fn from_center_half(center: Vec3, half: Vec3) -> Self {
        Self { min: center - half, max: center + half }
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn translated(&self, d: Vec3) -> Self {
        Self { min: self.min + d, max: self.max + d }
    }

    /// Grow the box by `r` on every side.
    pub fn inflate(&self, r: f32) -> Self {
        Self { min: self.min - Vec3::splat(r), max: self.max + Vec3::splat(r) }
    }

    /// Grow the box to cover its sweep along `d`.
    pub fn swept(&self, d: Vec3) -> Self {
        Self { min: self.min.min(self.min + d), max: self.max.max(self.max + d) }
    }

    /// Strict overlap (touching faces do not count).
    pub fn intersects(&self, o: &Aabb) -> bool {
        self.min.x < o.max.x
            && self.max.x > o.min.x
            && self.min.y < o.max.y
            && self.max.y > o.min.y
            && self.min.z < o.max.z
            && self.max.z > o.min.z
    }
}
