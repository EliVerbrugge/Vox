use vs_core::glam::IVec3;

use crate::{Face, Mesher, Quad, Volume, face_key, unpack_key};

/// One quad per visible face. Simple reference implementation for testing other meshers.
pub struct CulledMesher;

impl Mesher for CulledMesher {
    fn mesh(&self, vol: &dyn Volume, out: &mut Vec<Quad>) {
        let s = vol.size().as_ivec3();
        for y in 0..s.y {
            for z in 0..s.z {
                for x in 0..s.x {
                    let p = IVec3::new(x, y, z);
                    for face in Face::ALL {
                        let key = face_key(vol, p, face);
                        if key != 0 {
                            let (material, ao) = unpack_key(key);
                            out.push(Quad { origin: p, width: 1, height: 1, face, material, ao });
                        }
                    }
                }
            }
        }
    }
}
