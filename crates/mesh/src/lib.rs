//! Meshing of cubic cell grids into quads.
//!
//! Input is any [`Volume`]: a box of cells, each either empty or an opaque material id. Output is
//! a list of axis-aligned [`Quad`]s. Converting quads into GPU vertices is the caller's job, so
//! this crate depends on neither voxel storage nor the renderer.
//!
//! Algorithms implement [`Mesher`] so they can be swapped and benchmarked against each other.

mod culled;
mod greedy;

pub use culled::CulledMesher;
pub use greedy::GreedyMesher;

use vs_core::glam::{IVec3, UVec3};

/// Opaque material id. 0 is reserved for "empty".
pub type Material = u16;

/// A box of cells to mesh, `size` cells on each axis, addressed `0..size`.
///
/// `get` must also answer for a one-cell border around the box (coordinates `-1` and `size`)
/// so faces on the edge can be culled against neighbours.
pub trait Volume {
    fn size(&self) -> UVec3;
    fn get(&self, p: IVec3) -> Material;
}

/// One of the six axis-aligned face directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Face {
    PosX = 0,
    NegX = 1,
    PosY = 2,
    NegY = 3,
    PosZ = 4,
    NegZ = 5,
}

impl Face {
    pub const ALL: [Face; 6] = [Face::PosX, Face::NegX, Face::PosY, Face::NegY, Face::PosZ, Face::NegZ];

    pub fn normal(self) -> IVec3 {
        match self {
            Face::PosX => IVec3::X,
            Face::NegX => IVec3::NEG_X,
            Face::PosY => IVec3::Y,
            Face::NegY => IVec3::NEG_Y,
            Face::PosZ => IVec3::Z,
            Face::NegZ => IVec3::NEG_Z,
        }
    }

    /// Axis the face points along (0 = x, 1 = y, 2 = z).
    pub fn axis(self) -> usize {
        self as usize / 2
    }

    pub fn positive(self) -> bool {
        (self as u8).is_multiple_of(2)
    }
}

/// An axis-aligned rectangle of faces sharing one material.
///
/// `origin` is the minimum cell covered. The quad lies on the `face` side of those cells and
/// spans `width` cells along axis `(face.axis() + 1) % 3` and `height` cells along
/// `(face.axis() + 2) % 3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quad {
    pub origin: IVec3,
    pub width: u32,
    pub height: u32,
    pub face: Face,
    pub material: Material,
}

impl Quad {
    /// The four corner positions in cell units, wound counter-clockwise seen from outside.
    pub fn corners(&self) -> [IVec3; 4] {
        let a = self.face.axis();
        let (u, v) = ((a + 1) % 3, (a + 2) % 3);
        let mut base = self.origin;
        if self.face.positive() {
            base[a] += 1;
        }
        let mut du = IVec3::ZERO;
        du[u] = self.width as i32;
        let mut dv = IVec3::ZERO;
        dv[v] = self.height as i32;
        // (u, v) is right-handed with the positive axis, so u -> v is CCW seen from +axis.
        if self.face.positive() {
            [base, base + du, base + du + dv, base + dv]
        } else {
            [base, base + dv, base + du + dv, base + du]
        }
    }
}

pub trait Mesher {
    /// Append quads for `vol` to `out`.
    fn mesh(&self, vol: &dyn Volume, out: &mut Vec<Quad>);
}

/// Shared visibility rule: a face is visible if its cell is filled and the neighbour is empty.
fn face_material(vol: &dyn Volume, p: IVec3, face: Face) -> Material {
    let m = vol.get(p);
    if m != 0 && vol.get(p + face.normal()) == 0 { m } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Solid(UVec3);
    impl Volume for Solid {
        fn size(&self) -> UVec3 {
            self.0
        }
        fn get(&self, p: IVec3) -> Material {
            let s = self.0.as_ivec3();
            if p.cmpge(IVec3::ZERO).all() && p.cmplt(s).all() { 1 } else { 0 }
        }
    }

    fn area(quads: &[Quad]) -> u32 {
        quads.iter().map(|q| q.width * q.height).sum()
    }

    #[test]
    fn culled_and_greedy_cover_same_area() {
        let vol = Solid(UVec3::new(4, 3, 5));
        let (mut a, mut b) = (Vec::new(), Vec::new());
        CulledMesher.mesh(&vol, &mut a);
        GreedyMesher.mesh(&vol, &mut b);
        let expected = 2 * (4 * 3 + 3 * 5 + 4 * 5);
        assert_eq!(area(&a), expected);
        assert_eq!(area(&b), expected);
        assert_eq!(b.len(), 6, "a solid box greedy-meshes to one quad per side");
    }
}
