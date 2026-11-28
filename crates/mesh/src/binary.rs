//! Binary greedy meshing: the same quads as [`GreedyMesher`](crate::GreedyMesher), found with
//! bitmasks instead of a per-cell scan.
//!
//! 1. Copy the volume (with its one-cell border) into a flat array: one `get` per cell instead
//!    of several per face.
//! 2. For each axis, pack every column of cells into a `u64` of solid bits. A face is visible
//!    where a solid bit has an empty neighbour, which two shifts find for a whole column at
//!    once.
//! 3. Only visible faces get a key (material + ambient occlusion), written into per-slice row
//!    bitmasks.
//! 4. Merge rectangles by walking set bits, in the same order and with the same rules as the
//!    classic greedy mesher, so the output is identical (and the tests check that).

use vs_core::glam::IVec3;

use crate::{Face, FaceKey, GreedyMesher, Material, Mesher, Quad, Volume, unpack_key};

/// Largest volume side this mesher handles (columns include the border, in a `u64`); bigger
/// volumes fall back to [`GreedyMesher`].
pub const MAX_SIZE: u32 = 62;

pub struct BinaryGreedyMesher;

impl Mesher for BinaryGreedyMesher {
    fn mesh(&self, vol: &dyn Volume, out: &mut Vec<Quad>) {
        let size = vol.size();
        if size.max_element() > MAX_SIZE || size.min_element() == 0 {
            GreedyMesher.mesh(vol, out);
            return;
        }
        Scratch::new(vol).mesh(out);
    }
}

struct Scratch<'a> {
    size: IVec3,
    /// Padded dimensions (size + 2 per axis).
    pad: IVec3,
    /// All cells including the border, in [`Volume::padded_cells`] order (x, then z, then y).
    cells: std::borrow::Cow<'a, [Material]>,
    /// Solid bits per column along each axis (see [`Scratch::columns`]).
    cols: [Vec<u64>; 3],
}

impl<'a> Scratch<'a> {
    fn new(vol: &'a dyn Volume) -> Self {
        let size = vol.size().as_ivec3();
        let pad = size + IVec3::splat(2);
        let len = (pad.x * pad.y * pad.z) as usize;
        let cells = match vol.padded_cells().filter(|c| c.len() == len) {
            Some(c) => std::borrow::Cow::Borrowed(c),
            None => {
                let mut cells = Vec::with_capacity(len);
                for y in -1..=size.y {
                    for z in -1..=size.z {
                        for x in -1..=size.x {
                            cells.push(vol.get(IVec3::new(x, y, z)));
                        }
                    }
                }
                std::borrow::Cow::Owned(cells)
            }
        };
        let mut s = Self { size, pad, cells, cols: Default::default() };
        s.columns();
        s
    }

    /// One pass over the cells builds the columns for all three axes. For axis `a` with
    /// `u = (a+1) % 3`, `v = (a+2) % 3`, column `i + j * size[u]` holds bit `k` for cell
    /// `k - 1` along `a` (so the border cells are bits 0 and `size[a] + 1`).
    fn columns(&mut self) {
        let (n, p) = (self.size, self.pad);
        let (nx, ny, nz) = (n.x as usize, n.y as usize, n.z as usize);
        let mut cols = [vec![0u64; ny * nz], vec![0u64; nz * nx], vec![0u64; nx * ny]];
        let mut i = 0;
        for py in 0..p.y as usize {
            let y_in = (1..=ny).contains(&py);
            for pz in 0..p.z as usize {
                let z_in = (1..=nz).contains(&pz);
                for px in 0..p.x as usize {
                    if self.cells[i] != 0 {
                        let x_in = (1..=nx).contains(&px);
                        if y_in && z_in {
                            cols[0][(py - 1) + (pz - 1) * ny] |= 1 << px;
                        }
                        if z_in && x_in {
                            cols[1][(pz - 1) + (px - 1) * nz] |= 1 << py;
                        }
                        if x_in && y_in {
                            cols[2][(px - 1) + (py - 1) * nx] |= 1 << pz;
                        }
                    }
                    i += 1;
                }
            }
        }
        self.cols = cols;
    }

    #[inline]
    fn idx(&self, p: IVec3) -> usize {
        ((p.x + 1) + self.pad.x * ((p.z + 1) + self.pad.z * (p.y + 1))) as usize
    }

    #[inline]
    fn get(&self, p: IVec3) -> Material {
        self.cells[self.idx(p)]
    }

    /// Same key as `face_key`, for a face already known to be visible.
    fn key(&self, p: IVec3, face: Face) -> FaceKey {
        let m = self.get(p);
        let front = p + face.normal();
        let a = face.axis();
        let (u, v) = ((a + 1) % 3, (a + 2) % 3);
        let solid = |du: i32, dv: i32| {
            let mut q = front;
            q[u] += du;
            q[v] += dv;
            self.get(q) != 0
        };
        let level = |su: i32, sv: i32| {
            let (s1, s2, c) = (solid(su, 0), solid(0, sv), solid(su, sv));
            if s1 && s2 { 0 } else { 3 - (s1 as u8 + s2 as u8 + c as u8) }
        };
        let ao = [level(-1, -1), level(1, -1), level(1, 1), level(-1, 1)];
        m as u32 | (ao[0] as u32) << 16 | (ao[1] as u32) << 18 | (ao[2] as u32) << 20 | (ao[3] as u32) << 22
    }

    fn mesh(&self, out: &mut Vec<Quad>) {
        let size = self.size;
        // Per face: for every slice, a row bitmask per v (bits along u) and the keys.
        let mut rows: Vec<u64> = Vec::new();
        let mut keys: Vec<FaceKey> = Vec::new();
        for axis in 0..3 {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let (ns, nu, nv) = (size[axis] as usize, size[u] as usize, size[v] as usize);
            let cols = &self.cols[axis];
            let inner = ((1u64 << ns) - 1) << 1;
            for face in [Face::ALL[axis * 2], Face::ALL[axis * 2 + 1]] {
                rows.clear();
                rows.resize(ns * nv, 0);
                keys.clear();
                keys.resize(ns * nu * nv, 0);
                let mut any = false;
                for j in 0..nv {
                    for i in 0..nu {
                        let c = cols[i + j * nu];
                        // Solid with an empty neighbour on the face side.
                        let visible = if face.positive() { c & !(c >> 1) } else { c & !(c << 1) } & inner;
                        let mut bits = visible;
                        while bits != 0 {
                            let k = bits.trailing_zeros() as usize;
                            bits &= bits - 1;
                            let s = k - 1;
                            let mut p = IVec3::ZERO;
                            p[axis] = s as i32;
                            p[u] = i as i32;
                            p[v] = j as i32;
                            rows[s * nv + j] |= 1 << i;
                            keys[(s * nv + j) * nu + i] = self.key(p, face);
                            any = true;
                        }
                    }
                }
                if !any {
                    continue;
                }
                for s in 0..ns {
                    let row = |j: usize| s * nv + j;
                    for j in 0..nv {
                        while rows[row(j)] != 0 {
                            let i = rows[row(j)].trailing_zeros() as usize;
                            let key = keys[row(j) * nu + i];
                            let mut w = 1;
                            while i + w < nu && rows[row(j)] & (1 << (i + w)) != 0 && keys[row(j) * nu + i + w] == key {
                                w += 1;
                            }
                            let span = ((1u64 << w) - 1) << i;
                            let mut h = 1;
                            while j + h < nv
                                && rows[row(j + h)] & span == span
                                && (i..i + w).all(|x| keys[row(j + h) * nu + x] == key)
                            {
                                h += 1;
                            }
                            for dy in 0..h {
                                rows[row(j + dy)] &= !span;
                            }
                            let mut origin = IVec3::ZERO;
                            origin[axis] = s as i32;
                            origin[u] = i as i32;
                            origin[v] = j as i32;
                            let (material, ao) = unpack_key(key);
                            out.push(Quad { origin, width: w as u32, height: h as u32, face, material, ao });
                        }
                    }
                }
            }
        }
    }
}

