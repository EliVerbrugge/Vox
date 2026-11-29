//! Building materials: which block the Wall and Block tools lay. Stone ones cost a stone a
//! block, wooden ones a wood.

use crate::resources::{STONE, WOOD};
use crate::world::Blocks;
use vs_economy::ResourceId;
use vs_voxel::BlockId;

/// A block the player can build walls and single blocks from. Sent in commands, so new ones go
/// last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Material {
    /// Dressed stone, the strongest wall.
    #[default]
    StoneWall,
    StoneBricks,
    Cobblestone,
    StoneTiles,
    DarkBricks,
    SandstoneBricks,
    MossyBricks,
    Planks,
    DarkPlanks,
    BirchPlanks,
    LogWall,
    Timber,
}

impl Material {
    /// In picker order: stone first, then wood.
    pub const ALL: [Material; 12] = [
        Material::StoneWall,
        Material::StoneBricks,
        Material::Cobblestone,
        Material::StoneTiles,
        Material::DarkBricks,
        Material::SandstoneBricks,
        Material::MossyBricks,
        Material::Planks,
        Material::DarkPlanks,
        Material::BirchPlanks,
        Material::LogWall,
        Material::Timber,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Material::StoneWall => "Stone wall",
            Material::StoneBricks => "Stone bricks",
            Material::Cobblestone => "Cobblestone",
            Material::StoneTiles => "Stone tiles",
            Material::DarkBricks => "Dark bricks",
            Material::SandstoneBricks => "Sandstone bricks",
            Material::MossyBricks => "Mossy bricks",
            Material::Planks => "Planks",
            Material::DarkPlanks => "Dark planks",
            Material::BirchPlanks => "Birch planks",
            Material::LogWall => "Logs",
            Material::Timber => "Timber",
        }
    }

    pub fn block(self, b: &Blocks) -> BlockId {
        match self {
            Material::StoneWall => b.wall,
            Material::StoneBricks => b.stone_bricks,
            Material::Cobblestone => b.cobblestone,
            Material::StoneTiles => b.stone_tiles,
            Material::DarkBricks => b.dark_bricks,
            Material::SandstoneBricks => b.sandstone_bricks,
            Material::MossyBricks => b.mossy_bricks,
            Material::Planks => b.planks,
            Material::DarkPlanks => b.dark_planks,
            Material::BirchPlanks => b.birch_planks,
            Material::LogWall => b.log_wall,
            Material::Timber => b.beam,
        }
    }

    pub fn is_wood(self) -> bool {
        matches!(self, Material::Planks | Material::DarkPlanks | Material::BirchPlanks | Material::LogWall | Material::Timber)
    }

    /// What one block costs (matches [`Blocks::build_cost`] for its block).
    pub fn cost(self) -> (ResourceId, u32) {
        if self.is_wood() { (WOOD, 1) } else { (STONE, 1) }
    }

    /// The next (or previous, `step < 0`) material in picker order, wrapping around.
    pub fn cycle(self, step: i32) -> Material {
        let i = Self::ALL.iter().position(|&m| m == self).unwrap_or(0) as i32;
        Self::ALL[(i + step).rem_euclid(Self::ALL.len() as i32) as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycling_wraps_both_ways() {
        assert_eq!(Material::StoneWall.cycle(-1), Material::Timber);
        assert_eq!(Material::Timber.cycle(1), Material::StoneWall);
        assert_eq!(Material::Planks.cycle(1), Material::DarkPlanks);
    }
}
