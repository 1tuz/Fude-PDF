import { test } from "node:test";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { readFileSync } from "node:fs";
import { getDocument } from "pdfjs-dist/legacy/build/pdf.mjs";
import { rectToView } from "../src/viewer/geometry.ts";
import { annotationRect, targetPageIndex, allowedUrl, staleAnnotation } from "../src/viewer/pdf-annotations.ts";

test("annotation rectangles account for CropBox, units and clipped pages", () => {
  const spec={unit:2,crop:[10,20,100,150]};
  assert.deepEqual(annotationRect([60,170,100,210],[30,40,470,660],spec),null);
  assert.deepEqual(annotationRect([60,410,100,450],[30,40,470,660],spec),{x:5,y:85,w:20,h:20});
  assert.deepEqual(annotationRect([40,410,100,450],[30,40,470,660],spec),{x:0,y:85,w:25,h:20});
  assert.equal(annotationRect([30,10,40,20],[30,40,470,660],spec),null);
});

test("cropped annotation location follows all four page rotations", () => {
  const rect=annotationRect([50,400,90,420],[30,40,470,660],{unit:1,crop:[0,0,440,620]});
  assert.deepEqual(rect,{x:20,y:240,w:40,h:20});
  for (const [rotation,expected] of [[0,{x:20,y:240,w:40,h:20}],[90,{x:360,y:20,w:20,h:40}],[180,{x:380,y:360,w:40,h:20}],[270,{x:240,y:380,w:20,h:40}]])
    assert.deepEqual(rectToView({width:440,height:620,rotation},rect),expected);
});

test("navigation follows source and current page order", () => {
  const renders=[{id:3,doc:0,index:2},{id:1,doc:0,index:0},{id:2,doc:0,index:1},{id:4,doc:1,index:0}];
  assert.equal(targetPageIndex(renders,[3,1,2,4],"base:7",2),0);
  assert.equal(targetPageIndex(renders,[3,1,2,4],"base:7",1),2);
  assert.equal(targetPageIndex(renders,[3,1,2,4],"source:0",0),3);
  assert.equal(targetPageIndex(renders,[3,1,2,4],"base:7",3),-1);
});

test("only explicit HTTP(S) and mail addresses are accepted", () => {
  for(const url of ["https://example.org/a","http://example.org","mailto:user@example.org"]) assert.equal(allowedUrl(url),true,url);
  for(const url of ["javascript:alert(1)","data:text/html,hi","file:///etc/passwd","https://example.org/\nfoo","//example.org",""]) assert.equal(allowedUrl(url),false,url);
});

test("PDF.js resolves a real original internal link through reordered render IDs", async () => {
  const task=getDocument({data:new Uint8Array(readFileSync(new URL("../../tests/fixtures/Annotations.pdf",import.meta.url))),disableFontFace:true,standardFontDataUrl:fileURLToPath(new URL("../node_modules/pdfjs-dist/standard_fonts/",import.meta.url))});
  const pdf=await task.promise;
  try {
    const page=await pdf.getPage(1);
    const link=(await page.getAnnotations()).find(a=>a.subtype==="Link" && a.dest);
    assert.ok(link);
    const dest=typeof link.dest==="string" ? await pdf.getDestination(link.dest) : link.dest;
    const index=Number.isInteger(dest[0]) ? dest[0] : await pdf.getPageIndex(dest[0]);
    const ids=Array.from({length:pdf.numPages},(_,i)=>i+1).reverse();
    const renders=Array.from({length:pdf.numPages},(_,i)=>({id:i+1,doc:0,index:i}));
    assert.equal(targetPageIndex(renders,ids,"base:1",index),ids.indexOf(index+1));
  } finally { await task.destroy(); }
});

test("deleting or moving one model annotation does not hide unrelated PDF annotations", () => {
  const one={id:1,kind:"link",x:10,y:20,w:30,h:10};
  const note={id:2,kind:"note",x:90,y:40,w:20,h:20};
  const other={x:180,y:80,w:25,h:25};
  assert.equal(staleAnnotation("link",one,[one,note],[note]),true);
  assert.equal(staleAnnotation("link",one,[one,note],[{...one,x:100},note]),true);
  assert.equal(staleAnnotation("note",note,[one,note],[note]),false);
  assert.equal(staleAnnotation("note",other,[one,note],[note]),false);
  assert.equal(staleAnnotation("link",one,[one,note],[one,note]),false);
});
