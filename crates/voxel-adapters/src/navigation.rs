use vs_core::glam::{IVec2, IVec3, UVec2};
use vs_nav::CostGrid;
use vs_voxel::{BlockRegistry, VoxelWorld};

/// Terrain columns as a 2D cost grid for ground units.
///
/// Each cell stores the height a unit would stand at (top solid block + 1). Steps up of one
/// block are walkable; taller steps are *diggable*: passable at a high cost, so the flow field
/// still finds a way through player walls when there is no way around them, and units that
/// reach the wall attack it.
pub struct VoxelNavGrid {
    pub origin: IVec2,
    pub size: UVec2,
    heights: Vec<i32>,
}

/// Extra cost per block of wall that must be dug through.
pub const DIG_COST_PER_BLOCK: f32 = 12.0;

impl VoxelNavGrid {
    pub fn build(world: &VoxelWorld, registry: &BlockRegistry, origin: IVec2, size: UVec2, y_range: (i32, i32)) -> Self {
        let mut heights = Vec::with_capacity((size.x * size.y) as usize);
        for z in 0..size.y as i32 {
            for x in 0..size.x as i32 {
                let (wx, wz) = (origin.x + x, origin.y + z);
                let top = world.top_where(wx, wz, y_range.0, y_range.1, |b| registry.is_solid(b));
                heights.push(top.map_or(y_range.0, |y| y + 1));
            }
        }
        Self { origin, size, heights }
    }

    pub fn world_to_cell(&self, x: f32, z: f32) -> IVec2 {
        IVec2::new(x.floor() as i32, z.floor() as i32) - self.origin
    }

    pub fn height(&self, cell: IVec2) -> Option<i32> {
        (cell.x >= 0 && cell.y >= 0 && (cell.x as u32) < self.size.x && (cell.y as u32) < self.size.y)
            .then(|| self.heights[(cell.x as u32 + cell.y as u32 * self.size.x) as usize])
    }

    /// World position of the standing surface in `cell`.
    pub fn surface(&self, cell: IVec2) -> Option<IVec3> {
        self.height(cell).map(|h| IVec3::new(cell.x + self.origin.x, h, cell.y + self.origin.y))
    }
}

impl CostGrid for VoxelNavGrid {
    fn size(&self) -> UVec2 {
        self.size
    }

    fn step_cost(&self, from: IVec2, to: IVec2) -> Option<f32> {
        let (hf, ht) = (self.height(from)?, self.height(to)?);
        let rise = ht - hf;
        Some(match rise {
            ..=1 => 1.0 + 0.25 * rise.unsigned_abs() as f32,
            _ => 1.0 + DIG_COST_PER_BLOCK * (rise - 1) as f32,
        })
    }
}
