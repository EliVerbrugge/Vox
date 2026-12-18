use vs_core::bevy_ecs::prelude::*;

/// Index into the [`BlockRegistry`]. `BlockId::AIR` is always 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct BlockId(pub u16);

impl BlockId {
    pub const AIR: BlockId = BlockId(0);

    pub fn is_air(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, Clone)]
pub struct BlockDef {
    pub name: &'static str,
    /// Blocks movement.
    pub solid: bool,
    /// Drawn as an opaque cube and hides neighbouring faces.
    pub opaque: bool,
    /// Water-like: not solid, but slows/blocks walkers.
    pub liquid: bool,
    /// sRGB colour (as picked in a colour picker), used by the render adapter until we have
    /// textures.
    pub color: [f32; 3],
    /// Colour of the vertical faces, if different (e.g. grass blocks show dirt on their sides).
    pub side_color: Option<[f32; 3]>,
    /// How many hits it takes to break; 0 = unbreakable.
    pub hardness: u8,
    /// What its faces look like up close (a stand-in for textures).
    pub surface: Surface,
    /// Can be climbed (a ladder): units go up and down it.
    pub climbable: bool,
}

/// Surface look of a block's faces. The render adapter turns it into a shader pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Surface {
    #[default]
    Plain,
    /// Staggered brick courses with mortar lines.
    Bricks,
    /// Boards with seams.
    Planks,
    /// A square grid of tiles.
    Tiles,
    /// Irregular stones set in mortar.
    Cobbles,
    /// One dressed stone with a bevelled edge.
    Framed,
    /// Vertical bark ridges.
    Bark,
    /// Natural ground and growth: plain colours, textured only where the finest detail is drawn.
    /// Grass on top, earth with a grassy lip on the sides.
    Grass,
    /// Soil, clay and gravel: crumbs and pebbles.
    Earth,
    /// Fine grains (sand, snow).
    Sand,
    /// Weathered rock with cracks.
    Rock,
    /// Rock with nuggets in it.
    Ore,
    /// Leaves.
    Foliage,
    /// Big dressed blocks with fine joints.
    Masonry,
}

impl BlockDef {
    pub const fn solid(name: &'static str, color: [f32; 3], hardness: u8) -> Self {
        Self { name, solid: true, opaque: true, liquid: false, color, side_color: None, hardness, surface: Surface::Plain, climbable: false }
    }

    pub const fn liquid(name: &'static str, color: [f32; 3]) -> Self {
        Self { name, solid: false, opaque: true, liquid: true, color, side_color: None, hardness: 0, surface: Surface::Plain, climbable: false }
    }

    pub const fn with_sides(mut self, side_color: [f32; 3]) -> Self {
        self.side_color = Some(side_color);
        self
    }

    pub const fn with_surface(mut self, surface: Surface) -> Self {
        self.surface = surface;
        self
    }
}

#[derive(Resource, Debug, Clone)]
pub struct BlockRegistry {
    defs: Vec<BlockDef>,
}

impl BlockRegistry {
    pub fn new() -> Self {
        Self {
            defs: vec![BlockDef {
                name: "air",
                solid: false,
                opaque: false,
                liquid: false,
                color: [0.0; 3],
                side_color: None,
                hardness: 0,
                surface: Surface::Plain,
                climbable: false,
            }],
        }
    }

    pub fn register(&mut self, def: BlockDef) -> BlockId {
        let id = BlockId(self.defs.len() as u16);
        self.defs.push(def);
        id
    }

    pub fn get(&self, id: BlockId) -> &BlockDef {
        &self.defs[id.0 as usize]
    }

    /// Number of block kinds (air included): ids run `0..len`.
    pub fn len(&self) -> usize {
        self.defs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }

    pub fn by_name(&self, name: &str) -> Option<BlockId> {
        self.defs.iter().position(|d| d.name == name).map(|i| BlockId(i as u16))
    }

    pub fn is_solid(&self, id: BlockId) -> bool {
        self.defs[id.0 as usize].solid
    }

    pub fn is_opaque(&self, id: BlockId) -> bool {
        self.defs[id.0 as usize].opaque
    }

    pub fn is_liquid(&self, id: BlockId) -> bool {
        self.defs[id.0 as usize].liquid
    }

    pub fn is_climbable(&self, id: BlockId) -> bool {
        self.defs[id.0 as usize].climbable
    }
}

impl Default for BlockRegistry {
    fn default() -> Self {
        Self::new()
    }
}
