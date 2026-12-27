import { test } from 'node:test';
import assert from 'node:assert/strict';
import { detectEdges, project, validQuad } from '../src/features/scan-math.ts';

test('perspective mapping preserves the four selected corners', () => {
  const points = [{ x: 12, y: 8 }, { x: 185, y: 20 }, { x: 165, y: 220 }, { x: 25, y: 190 }];
  assert.equal(validQuad(points), true);
  for (const [index, [u, v]] of [[0, 0], [1, 0], [1, 1], [0, 1]].entries()) {
    const point = project(points, u, v);
    assert.ok(Math.abs(point.x - points[index].x) < 1e-8 && Math.abs(point.y - points[index].y) < 1e-8);
  }
  assert.equal(validQuad([points[0], points[2], points[1], points[3]]), false);
});

test('a blank photo falls back to the full image', () => {
  const data = new Uint8ClampedArray(100 * 80 * 4).fill(255);
  assert.deepEqual(detectEdges(data, 100, 80), [{ x: 0, y: 0 }, { x: 99, y: 0 }, { x: 99, y: 79 }, { x: 0, y: 79 }]);
});
