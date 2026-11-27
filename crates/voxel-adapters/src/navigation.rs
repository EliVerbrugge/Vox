use vs_core::glam::{IVec2, IVec3, UVec2};
use vs_nav::CostGrid;
use vs_voxel::{BlockRegistry, VoxelWorld};

/// Terrain columns as a 2D cost grid for ground units.
///
/// Each cell stores the height a unit would stand at (top solid block + 1) and whether that
/// spot is under water. Steps up of one block are walkable. Taller steps are *diggable*:
/// passable at a high cost for units that can break blocks (see [`NavGrid::diggers`]), so the flow
/// field still finds a way through player walls, and units that reach the wall attack it.
///
/// Limitation: one walkable surface per column (no bridges or walking on top of walls yet).
pub struct VoxelNavGrid {
    pub origin: IVec2,
    pub size: UVec2,
    y_range: (i32, i32),
    heights: Vec<i32>,
    water: Vec<bool>,
}

/// Extra cost per block of wall that must be dug through.
pub const DIG_COST_PER_BLOCK: f32 = 12.0;
/// Cost multiplier for wading through water.
pub const WATER_COST: f32 = 4.0;

impl VoxelNavGrid {
    pub fn build(world: &VoxelWorld, registry: &BlockRegistry, origin: IVec2, size: UVec2, y_range: (i32, i32)) -> Self {
        let n = (size.x * size.y) as usize;
        let mut grid = Self { origin, size, y_range, heights: vec![y_range.0; n], water: vec![false; n] };
        for z in 0..size.y as i32 {
            for x in 0..size.x as i32 {
                grid.update_column(world, registry, IVec2::new(x, z));
            }
        }
        grid
    }

    /// Re-read one column after an edit. Cheap; call it for every edited voxel.
    pub fn update_column(&mut self, world: &VoxelWorld, registry: &BlockRegistry, cell: IVec2) {
        let Some(i) = self.index(cell) else { return };
        let (wx, wz) = (self.origin.x + cell.x, self.origin.y + cell.y);
        let top = world.top_where(wx, wz, self.y_range.0, self.y_range.1, |b| registry.is_solid(b));
        let h = top.map_or(self.y_range.0, |y| y + 1);
        self.heights[i] = h;
        self.water[i] = registry.is_liquid(world.get(IVec3::new(wx, h, wz)));
    }

    pub fn world_to_cell(&self, x: f32, z: f32) -> IVec2 {
        IVec2::new(x.floor() as i32, z.floor() as i32) - self.origin
    }

    pub fn cell_center(&self, cell: IVec2) -> (f32, f32) {
        ((cell.x + self.origin.x) as f32 + 0.5, (cell.y + self.origin.y) as f32 + 0.5)
    }

    fn index(&self, cell: IVec2) -> Option<usize> {
        (cell.x >= 0 && cell.y >= 0 && (cell.x as u32) < self.size.x && (cell.y as u32) < self.size.y)
            .then(|| (cell.x as u32 + cell.y as u32 * self.size.x) as usize)
    }

    pub fn height(&self, cell: IVec2) -> Option<i32> {
        self.index(cell).map(|i| self.heights[i])
    }

    pub fn is_water(&self, cell: IVec2) -> bool {
        self.index(cell).is_some_and(|i| self.water[i])
    }

    /// World position of the standing surface in `cell`.
    pub fn surface(&self, cell: IVec2) -> Option<IVec3> {
        self.height(cell).map(|h| IVec3::new(cell.x + self.origin.x, h, cell.y + self.origin.y))
    }

    /// Cost view for units that dig through walls (enemies).
    pub fn diggers(&self) -> NavGrid<'_> {
        NavGrid { grid: self, can_dig: true }
    }

    /// Cost view for units that only walk (workers): tall steps are impassable.
    pub fn walkers(&self) -> NavGrid<'_> {
        NavGrid { grid: self, can_dig: false }
    }
}

/// A [`CostGrid`] view of a [`VoxelNavGrid`] for one kind of unit.
pub struct NavGrid<'a> {
    grid: &'a VoxelNavGrid,
    can_dig: bool,
}

impl CostGrid for NavGrid<'_> {
    fn size(&self) -> UVec2 {
        self.grid.size
    }

    fn step_cost(&self, from: IVec2, to: IVec2) -> Option<f32> {
        let (hf, ht) = (self.grid.height(from)?, self.grid.height(to)?);
        let rise = ht - hf;
        let base = if rise <= 1 {
            1.0 + 0.25 * rise.unsigned_abs() as f32
        } else if self.can_dig {
            1.0 + DIG_COST_PER_BLOCK * (rise - 1) as f32
        } else {
            return None;
        };
        Some(if self.grid.is_water(to) { base * WATER_COST } else { base })
    }
}
