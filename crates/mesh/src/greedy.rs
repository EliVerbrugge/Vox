use vs_core::glam::IVec3;

use crate::{Face, FaceKey, Mesher, Quad, Volume, face_key, unpack_key};

/// Classic greedy meshing: for each face direction and slice, merge visible faces with the same
/// material and occlusion pattern into maximal rectangles.
///
/// [`crate::BinaryGreedyMesher`] produces the same quads much faster; this one stays as the
/// reference implementation.
pub struct GreedyMesher;

impl Mesher for GreedyMesher {
    fn mesh(&self, vol: &dyn Volume, out: &mut Vec<Quad>) {
        let size = vol.size().as_ivec3();
        let mut mask: Vec<FaceKey> = Vec::new();

        for face in Face::ALL {
            let a = face.axis();
            let (u, v) = ((a + 1) % 3, (a + 2) % 3);
            let (nu, nv) = (size[u] as usize, size[v] as usize);
            mask.clear();
            mask.resize(nu * nv, 0);

            for slice in 0..size[a] {
                // Build the visibility mask for this slice.
                for j in 0..nv {
                    for i in 0..nu {
                        let mut p = IVec3::ZERO;
                        p[a] = slice;
                        p[u] = i as i32;
                        p[v] = j as i32;
                        mask[i + j * nu] = face_key(vol, p, face);
                    }
                }

                // Extract rectangles.
                for j in 0..nv {
                    let mut i = 0;
                    while i < nu {
                        let m = mask[i + j * nu];
                        if m == 0 {
                            i += 1;
                            continue;
                        }
                        let mut w = 1;
                        while i + w < nu && mask[i + w + j * nu] == m {
                            w += 1;
                        }
                        let mut h = 1;
                        'grow: while j + h < nv {
                            for k in 0..w {
                                if mask[i + k + (j + h) * nu] != m {
                                    break 'grow;
                                }
                            }
                            h += 1;
                        }
                        for dy in 0..h {
                            for dx in 0..w {
                                mask[i + dx + (j + dy) * nu] = 0;
                            }
                        }
                        let mut origin = IVec3::ZERO;
                        origin[a] = slice;
                        origin[u] = i as i32;
                        origin[v] = j as i32;
                        let (material, ao) = unpack_key(m);
                        out.push(Quad { origin, width: w as u32, height: h as u32, face, material, ao });
                        i += w;
                    }
                }
            }
        }
    }
}
