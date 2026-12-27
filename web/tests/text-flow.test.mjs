import { test } from "node:test";
import assert from "node:assert/strict";
import { paragraphLines, intersects, fitLines } from "../src/features/text-flow.ts";
const glyph = (ch, x, bottom, font = "A") => ({ch,x,right:x+5,top:bottom-8,bottom,size:10,hidden:false,bold:false,italic:false,font});
test("paragraph grouping keeps aligned consecutive lines apart from columns and fonts", () => {
  const a=glyph("A",10,20), b=glyph("B",16,20), c=glyph("C",10,33), d=glyph("D",100,20), e=glyph("E",10,60), f=glyph("F",10,46,"other");
  const lines=paragraphLines([a,b,c,d,e,f],a);
  assert.deepEqual(lines,[[a,b],[c]]);
});
test("rectangle intersection excludes touching edges", () => {
  const rect={x:0,y:0,w:10,h:10};
  assert.equal(intersects(rect,{x:9,y:2,w:2,h:2}),true);
  assert.equal(intersects(rect,{x:10,y:2,w:2,h:2}),false);
});

test("fit reserves room before overlapping content and allows continuation", () => {
  const obstacles=[{x:20,y:80,w:80,h:20}, {x:200,y:30,w:20,h:30}];
  assert.equal(fitLines(20,20,100,200,15,obstacles),4);
  assert.equal(fitLines(20,85,100,200,15,obstacles),0);
  assert.equal(fitLines(120,20,50,200,15,obstacles),12);
});
