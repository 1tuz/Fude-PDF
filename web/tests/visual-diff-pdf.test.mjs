import { test } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { mkdtempSync,readFileSync,rmSync,writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { visualDiff } from "../src/features/visual-diff.ts";
const root=fileURLToPath(new URL("../../",import.meta.url));
const require=createRequire(import.meta.url), wasm=require("../src/wasm-node/fude.cjs");
wasm.init();
function run(cmd,args){const result=spawnSync(cmd,args,{encoding:"utf8"});assert.equal(result.status,0,`${cmd}: ${result.stderr}`);return result.stdout;}
function pixels(path){
  const data=readFileSync(path);let pos=0;const token=()=>{while(data[pos]===32||data[pos]===10||data[pos]===13)pos++;let start=pos;while(pos<data.length&&data[pos]>32)pos++;return data.subarray(start,pos).toString();};
  assert.equal(token(),"P6");const w=Number(token()),h=Number(token());assert.equal(Number(token()),255);pos++;const rgb=data.subarray(pos);assert.equal(rgb.length,w*h*3);
  const rgba=new Uint8ClampedArray(w*h*4);for(let i=0;i<w*h;i++){rgba[i*4]=rgb[i*3];rgba[i*4+1]=rgb[i*3+1];rgba[i*4+2]=rgb[i*3+2];rgba[i*4+3]=255;}return {w,h,rgba};
}
test("same real PDF text and a changed vector produce a visual difference",()=>{
  const tmp=mkdtempSync(join(root,"target","visual-diff-"));
  try {
    const e=wasm.Engine.open(readFileSync(join(root,"tests","fixtures","cyrillic-text.pdf")));
    const opts=JSON.stringify({entropy:Array(32).fill(7)});writeFileSync(join(tmp,"before.pdf"),e.export(opts));
    e.apply(JSON.stringify({op:"addObjects",args:{pageId:1,objects:[{id:0,kind:"square",x:200,y:300,w:100,h:50,stroke:"#ff0000",fill:"#ff0000",strokeWidth:1,color:"#ff0000",opacity:100,angle:0}]}}));
    writeFileSync(join(tmp,"after.pdf"),e.export(opts));
    assert.equal(run("pdftotext",[join(tmp,"before.pdf"),"-"]),run("pdftotext",[join(tmp,"after.pdf"),"-"]));
    for(const name of ["before","after"])run("pdftoppm",["-f","1","-l","1","-r","36","-singlefile",join(tmp,`${name}.pdf`),join(tmp,name)]);
    const a=pixels(join(tmp,"before.ppm")),b=pixels(join(tmp,"after.ppm"));assert.equal(a.w,b.w);assert.equal(a.h,b.h);
    const box=visualDiff(a.rgba,b.rgba,a.w,a.h);assert.ok(box, "the changed vector must be detected");
    assert.ok(box.w>10 && box.h>10,JSON.stringify(box));
  } finally { rmSync(tmp,{recursive:true,force:true}); }
});
