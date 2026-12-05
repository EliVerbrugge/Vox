// Checks layout.js against the game's own layout (vs_core::lattice): reads the game's answers
// for a set of cells and points as JSON on stdin and works out the same here. Exits 0 when they
// agree (within a hundred-thousandth of a block), 1 with what differs. Run by the server's tests.

import { center, polygon, gap, toPlane, fromPlane, cellAt } from "./layout.js";

const input = await new Promise((done) => {
  let s = "";
  process.stdin.on("data", (d) => (s += d));
  process.stdin.on("end", () => done(s));
});
const cases = JSON.parse(input);
const near = (a, b) => Math.abs(a - b) < 1e-5;
const samePoints = (a, b) => (a === null && b === null) || (a && b && a.length === b.length && a.every((p, i) => near(p[0], b[i][0]) && near(p[1], b[i][1])));
let bad = 0;
for (const c of cases) {
  const mine = {
    center: center(c.shape, c.cell),
    polygon: polygon(c.shape, c.cell),
    gap: gap(c.shape, c.cell),
    to_plane: toPlane(c.shape, c.point),
    from_plane: fromPlane(c.shape, c.plane),
    cell_at: cellAt(c.shape, c.plane),
  };
  const fails = [];
  if (!samePoints([mine.center], [c.center])) fails.push("center");
  if (!samePoints(mine.polygon, c.polygon)) fails.push("polygon");
  if (!samePoints(mine.gap, c.gap)) fails.push("gap");
  if (!samePoints([mine.to_plane], [c.to_plane])) fails.push("to_plane");
  if (!samePoints([mine.from_plane], [c.from_plane])) fails.push("from_plane");
  if (mine.cell_at[0] !== c.cell_at[0] || mine.cell_at[1] !== c.cell_at[1]) fails.push("cell_at");
  if (fails.length) {
    bad++;
    if (bad <= 5) console.error(`${c.shape} cell ${c.cell} point ${c.point} plane ${c.plane}: ${fails.join(", ")} differ: ${JSON.stringify(mine)} vs ${JSON.stringify(c)}`);
  }
}
console.log(`layout: ${cases.length - bad} of ${cases.length} cases agree`);
process.exit(bad ? 1 : 0);
