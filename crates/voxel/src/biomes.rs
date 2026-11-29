//! Painted biome maps: a coarse grid of biome cells (e.g. drawn in the map maker) that steers
//! terrain generation. Cells blend smoothly into each other.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Biome {
    Plains = 0,
    Forest = 1,
    Hills = 2,
    Mountains = 3,
    Water = 4,
    Sand = 5,
}

impl Biome {
    pub const COUNT: usize = 6;
    pub const ALL: [Biome; 6] = [Biome::Plains, Biome::Forest, Biome::Hills, Biome::Mountains, Biome::Water, Biome::Sand];

    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.get(v as usize).copied()
    }

    pub fn name(self) -> &'static str {
        match self {
            Biome::Plains => "Plains",
            Biome::Forest => "Forest",
            Biome::Hills => "Hills",
            Biome::Mountains => "Mountains",
            Biome::Water => "Water",
            Biome::Sand => "Sand",
        }
    }

    /// Display colour (sRGB) for painting tools and previews.
    pub fn color(self) -> [u8; 3] {
        match self {
            Biome::Plains => [126, 186, 84],
            Biome::Forest => [46, 112, 52],
            Biome::Hills => [150, 140, 88],
            Biome::Mountains => [130, 130, 136],
            Biome::Water => [56, 128, 210],
            Biome::Sand => [226, 208, 150],
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BiomeMap {
    pub width: u32,
    pub height: u32,
    /// Row-major, `width * height` cells.
    pub cells: Vec<Biome>,
    /// World x/z of the map's minimum corner, and the world size it covers (square).
    pub origin: (f32, f32),
    pub extent: f32,
}

impl BiomeMap {
    pub fn filled(width: u32, height: u32, biome: Biome, origin: (f32, f32), extent: f32) -> Self {
        Self { width, height, cells: vec![biome; (width * height) as usize], origin, extent }
    }

    /// Parse the compact text form: one digit (`0`–`5`) per cell, row-major.
    pub fn from_digits(width: u32, height: u32, digits: &str, origin: (f32, f32), extent: f32) -> Option<Self> {
        let cells: Option<Vec<Biome>> = digits.bytes().map(|b| b.checked_sub(b'0').and_then(Biome::from_u8)).collect();
        let cells = cells?;
        (cells.len() == (width * height) as usize).then_some(Self { width, height, cells, origin, extent })
    }

    pub fn to_digits(&self) -> String {
        self.cells.iter().map(|&b| (b'0' + b as u8) as char).collect()
    }

    pub fn get(&self, cx: i32, cz: i32) -> Biome {
        let x = cx.clamp(0, self.width as i32 - 1) as u32;
        let z = cz.clamp(0, self.height as i32 - 1) as u32;
        self.cells[(x + z * self.width) as usize]
    }

    pub fn set(&mut self, cx: i32, cz: i32, b: Biome) {
        if cx >= 0 && cz >= 0 && (cx as u32) < self.width && (cz as u32) < self.height {
            self.cells[(cx as u32 + cz as u32 * self.width) as usize] = b;
        }
    }

    /// Paint a filled circle of cells.
    pub fn paint(&mut self, cx: i32, cz: i32, radius: i32, b: Biome) {
        for z in -radius..=radius {
            for x in -radius..=radius {
                if x * x + z * z <= radius * radius {
                    self.set(cx + x, cz + z, b);
                }
            }
        }
    }

    fn bilinear(&self, x: f32, z: f32, w: &mut [f32; Biome::COUNT], scale: f32) {
        let cell = self.extent / self.width as f32;
        let gx = (x - self.origin.0) / cell - 0.5;
        let gz = (z - self.origin.1) / cell - 0.5;
        let (x0, z0) = (gx.floor() as i32, gz.floor() as i32);
        let (tx, tz) = (gx - x0 as f32, gz - z0 as f32);
        for (dx, dz, k) in [(0, 0, (1.0 - tx) * (1.0 - tz)), (1, 0, tx * (1.0 - tz)), (0, 1, (1.0 - tx) * tz), (1, 1, tx * tz)] {
            w[self.get(x0 + dx, z0 + dz) as usize] += k * scale;
        }
    }

    /// Blend weights of each biome at world (x, z); they sum to 1. Sampled over a small
    /// neighbourhood so borders become gentle transitions instead of cliffs.
    pub fn weights(&self, x: f32, z: f32) -> [f32; Biome::COUNT] {
        let mut w = [0.0; Biome::COUNT];
        let r = self.extent / self.width as f32 * 0.9;
        let offsets = [(0.0, 0.0), (r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r)];
        let k = 1.0 / offsets.len() as f32;
        for (ox, oz) in offsets {
            self.bilinear(x + ox, z + oz, &mut w, k);
        }
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_round_trip_and_weights_blend() {
        let mut m = BiomeMap::filled(8, 8, Biome::Plains, (0.0, 0.0), 32.0);
        m.paint(6, 6, 1, Biome::Water);
        let back = BiomeMap::from_digits(8, 8, &m.to_digits(), (0.0, 0.0), 32.0).unwrap();
        assert_eq!(back, m);
        let w = m.weights(26.0, 26.0);
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4);
        assert!(w[Biome::Water as usize] > 0.5, "inside the painted lake");
        assert!(m.weights(2.0, 2.0)[Biome::Plains as usize] > 0.99);
        assert!(BiomeMap::from_digits(2, 2, "019", (0.0, 0.0), 8.0).is_none());
    }
}
