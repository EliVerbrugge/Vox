//! Building materials: which block the Wall and Block tools lay. Stone ones cost a stone a
//! block, wooden ones a wood.

use crate::resources::{STONE, WOOD};
use crate::world::Blocks;
use vs_economy::ResourceId;
use vs_voxel::BlockId;

/// How a line of blocks is shaped: solid, or with gaps that make pillars, arches, battlements or
/// windows. Sent in commands, so new ones go last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Shape {
    /// A plain wall, every block filled.
    #[default]
    Solid,
    /// Columns every other block along the line.
    Pillars,
    /// A run of arches: a pillar every fourth block, a lintel across the top and shoulders that
    /// round the opening.
    Arches,
    /// A wall with gaps along its top edge.
    Battlements,
    /// A wall with a window opening every third block.
    Windows,
}

impl Shape {
    /// The shapes with a tool of their own, in menu order.
    pub const TOOLS: [Shape; 4] = [Shape::Pillars, Shape::Arches, Shape::Battlements, Shape::Windows];

    pub fn name(self) -> &'static str {
        match self {
            Shape::Solid => "Wall",
            Shape::Pillars => "Pillars",
            Shape::Arches => "Arches",
            Shape::Battlements => "Battlements",
            Shape::Windows => "Windows",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Shape::Solid => "wall",
            Shape::Pillars => "pillars",
            Shape::Arches => "arches",
            Shape::Battlements => "battlements",
            Shape::Windows => "windows",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Shape::Solid => "Drag a line for a wall",
            Shape::Pillars => "Click for a pillar, drag a line for a colonnade (a column every other block; ↑/↓ change the height)",
            Shape::Arches => "Click for one arch, drag a line for an arcade (↑/↓ change the height) · pick the material below",
            Shape::Battlements => "Drag a line for a wall with crenellations along the top (↑/↓ change the height)",
            Shape::Windows => "Drag a line for a wall with a window every third block (↑/↓ change the height)",
        }
    }

    /// How tall it is by default (builders reach four blocks up from the ground).
    pub fn default_height(self) -> i32 {
        match self {
            Shape::Pillars => 4,
            Shape::Arches => 4,
            Shape::Solid | Shape::Battlements | Shape::Windows => 3,
        }
    }

    /// Does the block `k` up (0 is the ground), `i` along a line, of a `height`-high shape get built?
    pub fn fills(self, i: i32, k: i32, height: i32) -> bool {
        let top = height - 1;
        match self {
            Shape::Solid => true,
            Shape::Pillars => i.rem_euclid(2) == 0,
            Shape::Arches => {
                let r = i.rem_euclid(4);
                r == 0 || k == top || (k == top - 1 && (r == 1 || r == 3))
            }
            Shape::Battlements => k < top || i.rem_euclid(2) == 0,
            Shape::Windows => !(i.rem_euclid(3) == 1 && height >= 3 && (k == 1 || (k == 2 && height >= 5))),
        }
    }
}

/// A block the player can build walls and single blocks from. Sent in commands, so new ones go
/// last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
