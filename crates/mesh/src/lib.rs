//! Meshing of cubic cell grids into quads.
//!
//! Input is any [`Volume`]: a box of cells, each either empty or an opaque material id. Output is
//! a list of axis-aligned [`Quad`]s. Converting quads into GPU vertices is the caller's job, so
//! this crate depends on neither voxel storage nor the renderer.
//!
//! Algorithms implement [`Mesher`] so they can be swapped and benchmarked against each other.

mod binary;
mod culled;
mod greedy;

pub use binary::BinaryGreedyMesher;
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

    /// Optional fast path: every cell including the one-cell border as one slice, x varying
    /// fastest, then z, then y: index `(x+1) + (sx+2) * ((z+1) + (sz+2) * (y+1))`. Each entry
    /// must equal `get` at that position. Meshers that can use it skip one call per cell.
    fn padded_cells(&self) -> Option<&[Material]> {
        None
    }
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

/// An axis-aligned rectangle of faces sharing one material and one ambient-occlusion pattern.
///
/// `origin` is the minimum cell covered. The quad lies on the `face` side of those cells and
/// spans `width` cells along axis `(face.axis() + 1) % 3` (u) and `height` cells along
/// `(face.axis() + 2) % 3` (v).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quad {
    pub origin: IVec3,
    pub width: u32,
    pub height: u32,
    pub face: Face,
    pub material: Material,
    /// Corner occlusion, 0 (darkest) ..= 3 (open), in (u-,v-), (u+,v-), (u+,v+), (u-,v+) order.
    pub ao: [u8; 4],
}

impl Quad {
    /// The four corners (cell units) with their occlusion, wound counter-clockwise seen from
    /// outside.
    pub fn vertices(&self) -> [(IVec3, u8); 4] {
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
        let [a00, a10, a11, a01] = self.ao;
        // (u, v) is right-handed with the positive axis, so u -> v is CCW seen from +axis.
        if self.face.positive() {
            [(base, a00), (base + du, a10), (base + du + dv, a11), (base + dv, a01)]
        } else {
            [(base, a00), (base + dv, a01), (base + du + dv, a11), (base + du, a10)]
        }
    }

    pub fn corners(&self) -> [IVec3; 4] {
        self.vertices().map(|(p, _)| p)
    }
}

pub trait Mesher {
    /// Append quads for `vol` to `out`.
    fn mesh(&self, vol: &dyn Volume, out: &mut Vec<Quad>);
}

/// Everything that decides whether two neighbouring faces may merge: material plus the AO
/// pattern. 0 = no visible face.
type FaceKey = u32;

/// A face is visible if its cell is filled and the neighbour is empty. The key packs the
/// material with the four corner occlusion levels.
fn face_key(vol: &dyn Volume, p: IVec3, face: Face) -> FaceKey {
    let m = vol.get(p);
    let n = face.normal();
    if m == 0 || vol.get(p + n) != 0 {
        return 0;
    }
    let ao = corner_ao(vol, p + n, face);
    m as u32 | (ao[0] as u32) << 16 | (ao[1] as u32) << 18 | (ao[2] as u32) << 20 | (ao[3] as u32) << 22
}

fn unpack_key(k: FaceKey) -> (Material, [u8; 4]) {
    let ao = |s: u32| ((k >> s) & 3) as u8;
    ((k & 0xffff) as Material, [ao(16), ao(18), ao(20), ao(22)])
}

/// Classic voxel AO: for each corner of the face, look at the two edge neighbours and the
/// diagonal in the layer in front of the face. `front` is the empty cell the face looks into.
fn corner_ao(vol: &dyn Volume, front: IVec3, face: Face) -> [u8; 4] {
    let a = face.axis();
    let (u, v) = ((a + 1) % 3, (a + 2) % 3);
    let solid = |du: i32, dv: i32| {
        let mut q = front;
        q[u] += du;
        q[v] += dv;
        vol.get(q) != 0
    };
    let level = |su: i32, sv: i32| {
        let (s1, s2, c) = (solid(su, 0), solid(0, sv), solid(su, sv));
        if s1 && s2 { 0 } else { 3 - (s1 as u8 + s2 as u8 + c as u8) }
    };
    [level(-1, -1), level(1, -1), level(1, 1), level(-1, 1)]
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

    /// 3x3 floor with one block standing on its middle-left cell.
    struct FloorAndBlock;
    impl Volume for FloorAndBlock {
        fn size(&self) -> UVec3 {
            UVec3::new(3, 2, 3)
        }
        fn get(&self, p: IVec3) -> Material {
            let inside = p.cmpge(IVec3::ZERO).all() && p.cmplt(IVec3::new(3, 2, 3)).all();
            (inside && (p.y == 0 || p == IVec3::new(0, 1, 1))) as Material
        }
    }

    #[test]
    fn ambient_occlusion_darkens_corners_and_splits_merges() {
        let mut culled = Vec::new();
        CulledMesher.mesh(&FloorAndBlock, &mut culled);
        // The floor top right next to the block is occluded on the block's side.
        let next_to_block = culled.iter().find(|q| q.face == Face::PosY && q.origin == IVec3::new(1, 0, 1)).unwrap();
        assert!(next_to_block.ao.iter().any(|&a| a < 3));
        let far_corner = culled.iter().find(|q| q.face == Face::PosY && q.origin == IVec3::new(2, 0, 2)).unwrap();
        assert_eq!(far_corner.ao, [3; 4]);

        let mut greedy = Vec::new();
        GreedyMesher.mesh(&FloorAndBlock, &mut greedy);
        assert_eq!(area(&greedy), area(&culled), "same surface either way");
        let floor_tops = greedy.iter().filter(|q| q.face == Face::PosY && q.origin.y == 0).count();
        assert!(floor_tops > 1, "differently-shaded floor cells must not merge into one quad");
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

#[cfg(test)]
mod binary_tests {
    use super::*;

    /// Random cells (a few materials, some empty) from a fixed seed. `get` answers for the
    /// border like any volume (here: random too), including edge and corner cells.
    struct Noise {
        size: UVec3,
        seed: u32,
        fill: u32,
    }
    impl Volume for Noise {
        fn size(&self) -> UVec3 {
            self.size
        }
        fn get(&self, p: IVec3) -> Material {
            let mut h = (p.x as u32).wrapping_mul(0x9E37_79B1) ^ (p.y as u32).wrapping_mul(0x85EB_CA77) ^ (p.z as u32).wrapping_mul(0xC2B2_AE3D) ^ self.seed;
            h ^= h >> 15;
            h = h.wrapping_mul(0x2C1B_3C6D);
            h ^= h >> 12;
            if h % 100 < self.fill { (h >> 8) as Material % 3 + 1 } else { 0 }
        }
    }

    /// Terrain-like: solid below a wavy surface, so there are big mergeable areas.
    struct Hills(UVec3);
    impl Volume for Hills {
        fn size(&self) -> UVec3 {
            self.0
        }
        fn get(&self, p: IVec3) -> Material {
            let h = 10 + ((p.x / 3 + p.z / 5) % 4) + (p.x * p.z % 7 == 0) as i32;
            if p.y < h - 3 { 2 } else if p.y < h { 1 } else { 0 }
        }
    }

    fn both(vol: &dyn Volume) -> (Vec<Quad>, Vec<Quad>) {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        GreedyMesher.mesh(vol, &mut a);
        BinaryGreedyMesher.mesh(vol, &mut b);
        (a, b)
    }

    #[test]
    fn binary_greedy_matches_greedy_exactly() {
        for &size in &[UVec3::new(1, 1, 1), UVec3::new(5, 7, 3), UVec3::new(32, 32, 32), UVec3::new(17, 32, 9), UVec3::new(62, 3, 40)] {
            for seed in 0..6 {
                for fill in [5, 30, 60, 95] {
                    let (a, b) = both(&Noise { size, seed, fill });
                    assert_eq!(a, b, "size {size:?} seed {seed} fill {fill}");
                }
            }
            let (a, b) = both(&Hills(size));
            assert_eq!(a, b, "hills {size:?}");
        }
        let (a, b) = both(&FloorAndBlockish);
        assert_eq!(a, b);
    }

    #[test]
    fn oversized_volumes_fall_back() {
        let (a, b) = both(&Hills(UVec3::new(70, 12, 4)));
        assert_eq!(a, b);
    }

    struct FloorAndBlockish;
    impl Volume for FloorAndBlockish {
        fn size(&self) -> UVec3 {
            UVec3::new(3, 2, 3)
        }
        fn get(&self, p: IVec3) -> Material {
            let inside = p.cmpge(IVec3::ZERO).all() && p.cmplt(IVec3::new(3, 2, 3)).all();
            (inside && (p.y == 0 || p == IVec3::new(0, 1, 1))) as Material
        }
    }
}
