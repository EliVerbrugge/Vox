// How to draw the map's cells as squares, octagons or hexagons: the same as the game's own
// (`vs_core::lattice`; a server test checks the two agree). Coordinates on the drawing plane
// are in blocks: x east, z south.
//
// - square: each cell a unit square, as the world is.
// - octagon: each cell an octagon, with a small square in the gap at each corner.
// - hex: pointy-topped hexagons one block across, odd rows (z odd) shifted half a cell east,
//   rows √3/2 apart.
//
// The game moves on squares, eight ways, whatever a client draws.

export const SHAPES = ["square", "octagon", "hex"];
export const HEX_ROW = 0.8660254;
export const HEX_RADIUS = 0.5773503;
export const OCTAGON_CUT = 0.2928932;

const mod2 = (n) => ((n % 2) + 2) % 2;
const hexShift = (row) => 0.5 * mod2(row);

// The shift between rows: each row's own at its middle, linear in between.
function hexShiftAt(z) {
  const t = z - 0.5;
  const k = Math.floor(t);
  const f = t - k;
  const a = hexShift(k), b = hexShift(k + 1);
  return a + (b - a) * f;
}

// World position [x, z] → the drawing plane.
export function toPlane(shape, [x, z]) {
  return shape === "hex" ? [x + hexShiftAt(z), z * HEX_ROW] : [x, z];
}

// The drawing plane → world position.
export function fromPlane(shape, [x, z]) {
  if (shape !== "hex") return [x, z];
  const wz = z / HEX_ROW;
  return [x - hexShiftAt(wz), wz];
}

export function center(shape, [x, z]) {
  return toPlane(shape, [x + 0.5, z + 0.5]);
}

// A cell's outline, corners in order round it.
export function polygon(shape, [x, z]) {
  if (shape === "square") return [[x, z], [x + 1, z], [x + 1, z + 1], [x, z + 1]];
  if (shape === "octagon") {
    const c = OCTAGON_CUT;
    return [[x + c, z], [x + 1 - c, z], [x + 1, z + c], [x + 1, z + 1 - c], [x + 1 - c, z + 1], [x + c, z + 1], [x, z + 1 - c], [x, z + c]];
  }
  const [mx, mz] = center(shape, [x, z]);
  const out = [];
  for (let i = 0; i < 6; i++) {
    const a = Math.PI / 6 + (i * Math.PI) / 3;
    out.push([mx + Math.cos(a) * HEX_RADIUS, mz + Math.sin(a) * HEX_RADIUS]);
  }
  return out;
}

// Octagons: the small square in the gap at the cell's south-east corner (or null).
export function gap(shape, [x, z]) {
  if (shape !== "octagon") return null;
  const ox = x + 1, oz = z + 1, c = OCTAGON_CUT;
  return [[ox, oz - c], [ox + c, oz], [ox, oz + c], [ox - c, oz]];
}

// The cell whose shape covers point [x, z] of the drawing plane.
export function cellAt(shape, [x, z]) {
  if (shape !== "hex") return [Math.floor(x), Math.floor(z)];
  const row = Math.floor(z / HEX_ROW);
  let best = [Infinity, [0, 0]];
  for (let r = row - 1; r <= row + 1; r++) {
    const cx = Math.round(x - hexShift(r) - 0.5);
    for (let c = cx - 1; c <= cx + 1; c++) {
      const [mx, mz] = center(shape, [c, r]);
      const d = (mx - x) ** 2 + (mz - z) ** 2;
      if (d < best[0]) best = [d, [c, r]];
    }
  }
  return best[1];
}
