import { test } from "node:test";
import assert from "node:assert/strict";
import { visualDiff } from "../src/features/visual-diff.ts";
const image=(width,height)=>new Uint8ClampedArray(width*height*4).fill(255);
test("graphics change with identical text is detected and located",()=>{
  const a=image(20,20),b=a.slice();
  for(let y=4;y<8;y++)for(let x=6;x<11;x++){const i=(y*20+x)*4;b[i]=20;b[i+1]=20;b[i+2]=20;}
  assert.deepEqual(visualDiff(a,b,20,20),{x:6,y:4,w:5,h:4});
  assert.equal(visualDiff(a,a,20,20),null);
});
test("small antialiasing and fewer than eight changed pixels are ignored",()=>{
  const a=image(20,20),b=a.slice(); for(let i=0;i<200;i+=4)b[i]=240;
  assert.equal(visualDiff(a,b,20,20),null);
  for(let i=0;i<7;i++) b[i*4]=0;
  assert.equal(visualDiff(a,b,20,20),null);
  assert.throws(()=>visualDiff(a,b,21,20));
});
