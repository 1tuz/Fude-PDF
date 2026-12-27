export interface Point { x: number; y: number }

/** Find prominent boundaries in a small image. The suggested corners are always editable. */
export function detectEdges(data: Uint8ClampedArray, width: number, height: number): Point[] {
  const corners: Point[] = [{ x: 0, y: 0 }, { x: width - 1, y: 0 }, { x: width - 1, y: height - 1 }, { x: 0, y: height - 1 }];
  const scores = [Infinity, -Infinity, -Infinity, Infinity];
  let count = 0;
  const gray = (x: number, y: number) => { const i = (y * width + x) * 4; return data[i] * 0.299 + data[i + 1] * 0.587 + data[i + 2] * 0.114; };
  for (let y = 2; y < height - 2; y += 2) for (let x = 2; x < width - 2; x += 2) {
    const gx = Math.abs(gray(x + 1, y) - gray(x - 1, y));
    const gy = Math.abs(gray(x, y + 1) - gray(x, y - 1));
    if (gx + gy < 65) continue;
    count++;
    const nx = x / width, ny = y / height;
    const values = [nx + ny, nx - ny, nx + ny, nx - ny];
    for (let i = 0; i < 4; i++) {
      if ((i === 0 || i === 3) ? values[i] < scores[i] : values[i] > scores[i]) { scores[i] = values[i]; corners[i] = { x, y }; }
    }
  }
  return count >= 20 && validQuad(corners) ? corners : [{ x: 0, y: 0 }, { x: width - 1, y: 0 }, { x: width - 1, y: height - 1 }, { x: 0, y: height - 1 }];
}

export function validQuad(p: Point[]): boolean {
  if (p.length !== 4) return false;
  const crosses = p.map((a, i) => { const b = p[(i + 1) % 4], c = p[(i + 2) % 4]; return (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x); });
  return crosses.every((cross) => cross > 1);
}

/** Project normalized output coordinates into the photographed quadrilateral. */
export function project(p: Point[], u: number, v: number): Point {
  const [a, b, c, d] = p;
  const dx1 = b.x - c.x, dx2 = d.x - c.x, dx3 = a.x - b.x + c.x - d.x;
  const dy1 = b.y - c.y, dy2 = d.y - c.y, dy3 = a.y - b.y + c.y - d.y;
  const denominator = dx1 * dy2 - dx2 * dy1;
  const g = Math.abs(denominator) < 1e-8 ? 0 : (dx3 * dy2 - dx2 * dy3) / denominator;
  const h = Math.abs(denominator) < 1e-8 ? 0 : (dx1 * dy3 - dx3 * dy1) / denominator;
  const scale = 1 + g * u + h * v;
  return { x: ((b.x - a.x + g * b.x) * u + (d.x - a.x + h * d.x) * v + a.x) / scale, y: ((b.y - a.y + g * b.y) * u + (d.y - a.y + h * d.y) * v + a.y) / scale };
}
