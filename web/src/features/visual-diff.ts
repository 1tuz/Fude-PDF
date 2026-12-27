export interface PixelBox { x: number; y: number; w: number; h: number }
/** Bounds of material pixel changes, ignoring small antialiasing differences. */
export function visualDiff(a: Uint8ClampedArray, b: Uint8ClampedArray, width: number, height: number): PixelBox | null {
  if (a.length !== width * height * 4 || b.length !== a.length || width <= 0 || height <= 0) throw new Error("Некорректный размер изображений");
  let left=width, top=height, right=-1, bottom=-1, count=0;
  for (let pixel=0; pixel<width*height; pixel++) {
    const offset=pixel*4;
    if (Math.max(Math.abs(a[offset]-b[offset]),Math.abs(a[offset+1]-b[offset+1]),Math.abs(a[offset+2]-b[offset+2]),Math.abs(a[offset+3]-b[offset+3])) <= 24) continue;
    const x=pixel%width, y=Math.floor(pixel/width); count++; left=Math.min(left,x); top=Math.min(top,y); right=Math.max(right,x); bottom=Math.max(bottom,y);
  }
  return count < 8 ? null : {x:left,y:top,w:right-left+1,h:bottom-top+1};
}
