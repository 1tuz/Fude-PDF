import type { Glyph, Rect } from "../engine/types";

/** Neighbouring lines with the same font and aligned starts; deliberately avoids columns. */
export function paragraphLines(glyphs: Glyph[], clicked: Glyph): Glyph[][] {
  const candidates = glyphs.filter(g => !g.hidden && g.font === clicked.font && g.bold === clicked.bold && g.italic === clicked.italic && Math.abs(g.size - clicked.size) < clicked.size * .1).sort((a, b) => a.bottom - b.bottom || a.x - b.x);
  const rows: Glyph[][] = [];
  for (const glyph of candidates) {
    const row = [...rows].reverse().find(r => Math.abs(r[0].bottom - glyph.bottom) <= clicked.size * .3);
    if (row) row.push(glyph); else rows.push([glyph]);
  }
  const runs: Glyph[][] = [];
  for (const row of rows) {
    row.sort((a,b) => a.x-b.x);
    let run: Glyph[] = [];
    for (const glyph of row) {
      if (run.length && glyph.x - run[run.length-1].right > clicked.size * 1.5) { runs.push(run); run = []; }
      run.push(glyph);
    }
    if (run.length) runs.push(run);
  }
  runs.sort((a,b) => a[0].bottom-b[0].bottom || a[0].x-b[0].x);
  const index = runs.findIndex(row => row.includes(clicked));
  if (index < 0) return [[clicked]];
  const anchor = runs[index][0];
  const adjacent = (a: Glyph[], b: Glyph[]): boolean => {
    const gap = Math.abs(b[0].bottom-a[0].bottom);
    return gap >= clicked.size * .65 && gap <= clicked.size * 1.8 && Math.abs(a[0].x-anchor.x) <= clicked.size && Math.abs(b[0].x-anchor.x) <= clicked.size;
  };
  const aligned = runs.filter(row => Math.abs(row[0].x-anchor.x) <= clicked.size);
  let first=aligned.indexOf(runs[index]), last=first;
  while (first>0 && adjacent(aligned[first-1], aligned[first])) first--;
  while (last+1<aligned.length && adjacent(aligned[last], aligned[last+1])) last++;
  return aligned.slice(first,last+1);
}

export function intersects(a: Rect, b: Rect): boolean {
  return a.x < b.x+b.w && a.x+a.w > b.x && a.y < b.y+b.h && a.y+a.h > b.y;
}

/** Number of whole lines above the first obstacle in a column. */
export function fitLines(x: number, y: number, width: number, pageHeight: number, lineHeight: number, obstacles: Rect[]): number {
  const bottom = obstacles.reduce((limit, obstacle) => {
    if (obstacle.x >= x + width || obstacle.x + obstacle.w <= x || obstacle.y + obstacle.h <= y) return limit;
    return Math.min(limit, Math.max(y, obstacle.y));
  }, pageHeight);
  return Math.max(0, Math.floor((bottom - y) / lineHeight));
}
