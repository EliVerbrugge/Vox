//! The map's lattice: what a cell is, which cells are next to each other, and how a client may
//! draw it.
//!
//! The simulation works on one lattice, [`Lattice::SQUARE8`]: square cells `[x, z]` (one block
//! each), each next to the eight round it. Everything that steps from cell to cell (navigation)
//! takes its steps from here, in this order, so it isn't wired to squares anywhere else.
//!
//! How a client draws the lattice is its own choice, a [`Shape`]; the game is the same whatever
//! it picks:
//! - [`Shape::Square`]: each cell a unit square (as the world is).
//! - [`Shape::Octagon`]: each cell an octagon, with a small square filling the gap at each
//!   corner (the truncated square tiling). An octagon touches its four side neighbours along
//!   an edge and its diagonal ones across a corner gap, so it shows eight-way movement as it is.
//! - [`Shape::Hex`]: pointy-topped hexagons one block across, in rows that shift half a cell
//!   to the east on odd rows (`z` odd), the rows `√3/2` apart. A hexagon shows six neighbours;
//!   the game's diagonal steps to the other two cross a corner.
//!
//! Positions map to the drawing plane with [`to_plane`] (continuously: a unit moving across rows
//! glides) and back with [`from_plane`]; [`cell_at`] is the cell whose shape covers a point of
//! the plane (for clicks). `clients/2d/layout.js` is the same in JavaScript, checked against
//! this by a test.

use glam::{IVec2, Vec2};

/// The cells and their neighbours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lattice {
    /// A stable name for the protocol.
    pub name: &'static str,
    /// The steps from a cell to its neighbours, in a fixed order (the order things that walk
    /// the lattice visit them in).
    pub steps: &'static [IVec2],
}

impl Lattice {
    /// Square cells, eight neighbours: the four sides, then the four diagonals.
    pub const SQUARE8: Lattice = Lattice {
        name: "square8",
        steps: &[IVec2::new(1, 0), IVec2::new(-1, 0), IVec2::new(0, 1), IVec2::new(0, -1), IVec2::new(1, 1), IVec2::new(1, -1), IVec2::new(-1, 1), IVec2::new(-1, -1)],
    };

    /// The neighbours of `cell`, in step order.
    pub fn neighbours(&self, cell: IVec2) -> impl Iterator<Item = IVec2> + '_ {
        self.steps.iter().map(move |d| cell + *d)
    }

    /// Does this step cross a corner (a diagonal, on squares)?
    pub fn is_diagonal(step: IVec2) -> bool {
        step.x != 0 && step.y != 0
    }
}

/// How a client draws the cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Square,
    Octagon,
    Hex,
}

impl Shape {
    pub const ALL: [Shape; 3] = [Shape::Square, Shape::Octagon, Shape::Hex];

    pub fn name(self) -> &'static str {
        match self {
            Shape::Square => "square",
            Shape::Octagon => "octagon",
            Shape::Hex => "hex",
        }
    }
}

/// Hex rows are this far apart (the cells one block across).
pub const HEX_ROW: f32 = 0.866_025_4;
/// A hexagon's corners are this far from its middle.
pub const HEX_RADIUS: f32 = 0.577_350_3;
/// How far an octagon's corners are cut back from the cell's: `(1 - side) / 2` with the side
/// `1 / (1 + √2)`, so every edge of the tiling is the same length.
pub const OCTAGON_CUT: f32 = 0.292_893_2;

/// How far east hex row `z` is shifted (half a cell on odd rows).
fn hex_shift(row: i32) -> f32 {
    0.5 * row.rem_euclid(2) as f32
}

/// The shift at a position between rows: from one row's middle to the next row's, linearly
/// (so it's each row's own shift at its middle, and continuous in between).
fn hex_shift_at(z: f32) -> f32 {
    let t = z - 0.5;
    let k = t.floor();
    let f = t - k;
    let (a, b) = (hex_shift(k as i32), hex_shift(k as i32 + 1));
    a + (b - a) * f
}

/// Where world position `(x, z)` goes on the drawing plane.
pub fn to_plane(shape: Shape, p: Vec2) -> Vec2 {
    match shape {
        Shape::Square | Shape::Octagon => p,
        Shape::Hex => Vec2::new(p.x + hex_shift_at(p.y), p.y * HEX_ROW),
    }
}

/// The world position a point of the drawing plane shows (inverse of [`to_plane`]).
pub fn from_plane(shape: Shape, q: Vec2) -> Vec2 {
    match shape {
        Shape::Square | Shape::Octagon => q,
        Shape::Hex => {
            let z = q.y / HEX_ROW;
            Vec2::new(q.x - hex_shift_at(z), z)
        }
    }
}

/// The middle of a cell on the drawing plane.
pub fn center(shape: Shape, cell: IVec2) -> Vec2 {
    to_plane(shape, cell.as_vec2() + Vec2::splat(0.5))
}

/// A cell's outline on the drawing plane, corners in order round it.
pub fn polygon(shape: Shape, cell: IVec2) -> Vec<Vec2> {
    let o = cell.as_vec2();
    match shape {
        Shape::Square => [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].iter().map(|&(x, z)| o + Vec2::new(x, z)).collect(),
        Shape::Octagon => {
            let c = OCTAGON_CUT;
            [(c, 0.0), (1.0 - c, 0.0), (1.0, c), (1.0, 1.0 - c), (1.0 - c, 1.0), (c, 1.0), (0.0, 1.0 - c), (0.0, c)].iter().map(|&(x, z)| o + Vec2::new(x, z)).collect()
        }
        Shape::Hex => {
            let m = center(shape, cell);
            // Pointy top: corners at 30°, 90°, … (the plane's z points south, so 90° is the
            // bottom point).
            (0..6)
                .map(|i| {
                    let a = std::f32::consts::FRAC_PI_6 + i as f32 * std::f32::consts::FRAC_PI_3;
                    m + Vec2::new(crate::dmath::cos(a), crate::dmath::sin(a)) * HEX_RADIUS
                })
                .collect()
        }
    }
}

/// Octagons only: the small square in the gap at the cell's south-east corner (each gap
/// belongs to the cell north-west of it, so every gap is drawn once).
pub fn gap(shape: Shape, cell: IVec2) -> Option<Vec<Vec2>> {
    (shape == Shape::Octagon).then(|| {
        let (o, c) = (cell.as_vec2() + Vec2::ONE, OCTAGON_CUT);
        vec![o + Vec2::new(0.0, -c), o + Vec2::new(c, 0.0), o + Vec2::new(0.0, c), o + Vec2::new(-c, 0.0)]
    })
}

/// The cell whose shape covers point `q` of the drawing plane (an octagon's corner gap counts
/// as the nearest of the four cells round it).
pub fn cell_at(shape: Shape, q: Vec2) -> IVec2 {
    match shape {
        Shape::Square | Shape::Octagon => q.floor().as_ivec2(),
        Shape::Hex => {
            // The nearest hexagon middle: in this row or the ones beside it.
            let row = (q.y / HEX_ROW).floor() as i32;
            let mut best = (f32::MAX, IVec2::ZERO);
            for z in row - 1..=row + 1 {
                let x = (q.x - hex_shift(z) - 0.5).round() as i32;
                for x in x - 1..=x + 1 {
                    let c = IVec2::new(x, z);
                    let d = center(shape, c).distance_squared(q);
                    if d < best.0 {
                        best = (d, c);
                    }
                }
            }
            best.1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec2, b: Vec2) -> bool {
        a.distance(b) < 1e-4
    }

    #[test]
    fn plane_mappings_round_trip_and_cell_middles_land_on_their_shapes() {
        for shape in Shape::ALL {
            for z in -7..7 {
                for x in -7..7 {
                    for (fx, fz) in [(0.5, 0.5), (0.1, 0.9), (0.93, 0.07), (0.0, 0.0)] {
                        let p = Vec2::new(x as f32 + fx, z as f32 + fz);
                        assert!(close(from_plane(shape, to_plane(shape, p)), p), "{shape:?} {p}");
                    }
                    let c = IVec2::new(x, z);
                    assert_eq!(cell_at(shape, center(shape, c)), c, "{shape:?} {c}");
                }
            }
        }
    }

    /// Hexagons tile: each has six neighbours a block away, sharing an edge (two corners).
    #[test]
    fn hexagons_have_six_neighbours_sharing_edges() {
        for c in [IVec2::new(0, 0), IVec2::new(3, 1), IVec2::new(-2, -3)] {
            let me = polygon(Shape::Hex, c);
            let mut touching = 0;
            for z in c.y - 2..=c.y + 2 {
                for x in c.x - 2..=c.x + 2 {
                    let o = IVec2::new(x, z);
                    if o == c {
                        continue;
                    }
                    let shared = polygon(Shape::Hex, o).iter().filter(|p| me.iter().any(|q| close(**p, *q))).count();
                    if shared > 0 {
                        assert_eq!(shared, 2, "{c} and {o} share an edge");
                        assert!((center(Shape::Hex, c).distance(center(Shape::Hex, o)) - 1.0).abs() < 1e-4);
                        touching += 1;
                    }
                }
            }
            assert_eq!(touching, 6, "{c}");
        }
    }

    /// Octagons with their corner gaps cover the plane: side neighbours share an edge, every
    /// edge is the same length, and the gap fits between four octagons.
    #[test]
    fn octagons_and_gaps_tile() {
        let me = polygon(Shape::Octagon, IVec2::ZERO);
        let east = polygon(Shape::Octagon, IVec2::X);
        assert_eq!(east.iter().filter(|p| me.iter().any(|q| close(**p, *q))).count(), 2, "an edge with the east one");
        let edges: Vec<f32> = (0..8).map(|i| me[i].distance(me[(i + 1) % 8])).collect();
        assert!(edges.iter().all(|e| (e - edges[0]).abs() < 1e-4), "{edges:?}");
        let g = gap(Shape::Octagon, IVec2::ZERO).unwrap();
        assert!((g[0].distance(g[1]) - edges[0]).abs() < 1e-4, "the gap's side is an octagon's");
        for n in [IVec2::ZERO, IVec2::X, IVec2::Y, IVec2::ONE] {
            let o = polygon(Shape::Octagon, n);
            assert_eq!(g.iter().filter(|p| o.iter().any(|q| close(**p, *q))).count(), 2, "the gap borders {n}");
        }
    }
}
