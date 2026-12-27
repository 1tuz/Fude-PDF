// Compare the actual editor overlay with PDF.js rendering of the exported bytes.
const wait=ms=>new Promise(r=>setTimeout(r,ms));
const {currentDoc,setZoom,applyOp,goPage,exportBytes}=await import("/src/state/actions.ts");
const {PdfDocs}=await import("/src/viewer/pdfdocs.ts");
const bytes=new Uint8Array(await (await fetch("/test-out/crop.pdf")).arrayBuffer());
for(let n=0;!window.fude && n<100;n++) await wait(60);
const id=await window.fude.openDocument({bytes,name:"crop.pdf"});
const pages=currentDoc().snapshot.view.pages;
for (const [i,page] of pages.entries()) {
  if (i) await applyOp(id,{op:"rotatePages",args:{pageIds:[page.id],degrees:i*90}});
  await applyOp(id,{op:"addObjects",args:{pageId:page.id,objects:[{
    id:0,kind:"signature",x:60,y:180,w:140,h:50,color:"#ff0000",angle:30,opacity:80,width:2,
    lines:[[[0,0],[100,0]],[[0,30],[100,30]],[[0,0],[0,30]],[[100,0],[100,30]]]
  }]}});
}
const objects=Object.values(currentDoc().snapshot.view.objects).flat();
if (new Set(objects.map(o=>o.id)).size!==objects.length) throw Error("Duplicate object ids");
const docs=new PdfDocs(), pdf=await docs.load("check",(await exportBytes(id)).bytes);
function bounds(canvas, w,h) {
  const {width,height}=canvas;
  const data=canvas.getContext("2d").getImageData(0,0,width,height).data;
  let left=width,top=height,right=-1,bottom=-1;
  for(let k=0;k<data.length;k+=4) if(data[k]>160 && data[k+1]<130 && data[k+2]<130 && data[k+3]>70) {
    const x=(k/4)%width, y=Math.floor(k/4/width);
    left=Math.min(x,left);right=Math.max(x,right);top=Math.min(y,top);bottom=Math.max(y,bottom);
  }
  if(right<0) throw Error("No red ink "+canvas.className+" "+width+"x"+height+" "+JSON.stringify(currentDoc().snapshot.view.objects).slice(0,200)+" "+document.getElementById("toast").textContent);
  return [left*w/width,top*h/height,(right+1)*w/width,(bottom+1)*h/height];
}
let max=0;
for(const zoom of [0.5,1,2]) {
  setZoom(id,"manual",zoom);await wait(250);
  for (let i=0;i<4;i++) {
    goPage(id,i,false);await wait(320);
    const overlay=document.querySelector('.page[data-page="'+i+'"] canvas.overlay');
    const page=await pdf.getPage(i+1), viewport=page.getViewport({scale:zoom});
    const canvas=document.createElement("canvas");
    canvas.width=Math.round(viewport.width);canvas.height=Math.round(viewport.height);
    if(!overlay || Math.abs(overlay.getBoundingClientRect().width-viewport.width)>2)
      throw Error("Unexpected zoom "+i+" "+zoom+" "+overlay?.getBoundingClientRect().width+" vs "+viewport.width);
    await page.render({canvas,viewport}).promise;
    const a=bounds(overlay,viewport.width,viewport.height), b=bounds(canvas,viewport.width,viewport.height);
    const error=Math.max(...a.map((v,k)=>Math.abs(v-b[k])));
    if(error>3)throw Error(JSON.stringify({i,zoom,error,a,b}));
    max=Math.max(max,error);
  }
}
if(testErrors.length)throw Error(testErrors.join());
return "PASS overlay vs PDF.js 12 cases, max "+max+" px";
