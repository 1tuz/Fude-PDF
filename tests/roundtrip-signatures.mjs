import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { readFileSync, writeFileSync } from "node:fs";
import { getDocument, Util, OPS } from "../web/node_modules/pdfjs-dist/legacy/build/pdf.mjs";
const require = createRequire(import.meta.url);
const wasm = require("../web/src/wasm-node/fude.cjs");
wasm.init();
const [source, output] = process.argv.slice(2);
const engine = wasm.Engine.open(readFileSync(source));
for (let pageId = 1; pageId <= 4; pageId++) {
  const degrees = (pageId - 1) * 90;
  if (degrees) engine.apply(JSON.stringify({op:"rotatePages",args:{pageIds:[pageId],degrees}}));
  const common = {id:0,kind:"signature",opacity:100};
  const objects = [
    {...common,x:60,y:180,w:140,h:50,color:"#ff0000",angle:30,lines:[[[0,0],[100,0]],[[0,30],[100,30]],[[0,0],[0,30]],[[100,0],[100,30]]],width:2},
    {...common,x:60,y:300,w:160,h:40,color:"#0000ff",angle:-20,name:"ALICE"},
  ];
  engine.apply(JSON.stringify({op:"addObjects",args:{pageId,objects}}));
}
engine.apply(JSON.stringify({op:"movePages",args:{pageIds:[4],before:1}}));
writeFileSync(output, engine.export(JSON.stringify({entropy:Array(32).fill(7)})));
const loading = getDocument({data:new Uint8Array(readFileSync(output)),disableFontFace:true, standardFontDataUrl:fileURLToPath(new URL("../web/node_modules/pdfjs-dist/standard_fonts/",import.meta.url))});
const pdf = await loading.promise;
assert.equal(pdf.numPages,4);
const near = (a,b,tol=1) => assert.ok(Math.abs(a-b) <= tol,`${a} != ${b} ± ${tol}`);
const rotate = (x,y,deg) => {const a=deg*Math.PI/180;return [x*Math.cos(a)-y*Math.sin(a),x*Math.sin(a)+y*Math.cos(a)];};
const viewportPoint = (x,y,r) => r===90 ? [620-y,x] : r===180 ? [440-x,620-y] : r===270 ? [y,440-x] : [x,y];
// Prata Regular metrics for the typed signature.
const ascent=1.056, descent=-0.386, baseline=40*ascent/(ascent-descent);
const [dx,dy]=rotate(-80,baseline-20,-20), baselinePoint=[140+dx,320+dy];
for (const [index, original] of [4,1,2,3].entries()) {
  const page = await pdf.getPage(index+1); const rotation=(original-1)*90;
  assert.equal(page.rotate,rotation); assert.deepEqual(page.view,[30,40,470,660]);
  const ops = (await page.getOperatorList()).fnArray;
  assert.ok(ops.filter(op=>op===OPS.constructPath).length>=4,"handwriting uses vector paths");
  assert.ok(!ops.some(op=>[OPS.paintImageXObject, OPS.paintInlineImageXObject, OPS.paintImageMaskXObject].includes(op)),"signature fixture contains no raster images");
  const items = (await page.getTextContent()).items;
  assert.ok(items.some(item => item.str === `PAGE${original}`));
  const signature=items.find(item => item.str === "ALICE"); assert.ok(signature, "typed signature remains searchable text");
  near(signature.width,160*.92,1);
  const annotations=await page.getAnnotations();
  const link=annotations.find(a=>a.subtype==="Link" && a.url===`https://example.com/${original}`);
  const field=annotations.find(a=>a.subtype==="Widget" && a.fieldName===`field${original}` && a.fieldValue===`value${original}`);
  assert.ok(link); assert.ok(field);
  assert.deepEqual(link.rect,[70,520,170,545]); assert.deepEqual(field.rect,[70,100,200,125]);
  const [expectedX,expectedY]=viewportPoint(...baselinePoint,rotation);
  for (const scale of [0.5,1,2]) {
    const transform=Util.transform(page.getViewport({scale}).transform,signature.transform);
    near(transform[4],expectedX*scale,0.3*scale); near(transform[5],expectedY*scale,0.3*scale);
    const angle=Math.atan2(transform[1],transform[0])*180/Math.PI;
    const expectedAngle=((rotation-20+180)%360)-180;
    near(((angle-expectedAngle+540)%360)-180,0,0.05);
  }
}
await loading.destroy();
console.log("PDF.js: 4 pages, order, rotation, CropBox, text, fields, links; typed signature at 3 scales: OK");
