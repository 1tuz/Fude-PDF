import { rectToPage, rectToView } from "../viewer/geometry";
import { EngineClient } from "../engine/client";
import type { ComparisonChange, Rect } from "../engine/types";
import { exportBytes, openDialog, reportError, runTask, store } from "../state/actions";
import { runtimeOf } from "../state/store";
import { esc } from "../ui/dom";
import { closeSide, openSide, sideThumbnail, type SideDocument, type SidePage } from "../viewer/pdfdocs";
import { visualDiff } from "./visual-diff";
import { registerAction, registerDialog } from "./registry";

const MAX_PAGES = 30;
const MAX_SECONDS = 20;
const MAX_PREVIEWS = 50;

function info(page: SidePage): {width:number;height:number;rotation:number} {
  const turned = page.rotation % 180 !== 0;
  return { width: turned ? page.height : page.width, height: turned ? page.width : page.height, rotation: page.rotation };
}
function thumbnailWidth(page: SidePage): number {
  return Math.min(240, 600 * page.width / page.height);
}
function pixelRect(box: {x:number;y:number;w:number;h:number}, canvas: HTMLCanvasElement, page: SidePage): Rect {
  return rectToPage(info(page), {x:box.x/canvas.width*page.width, y:box.y/canvas.height*page.height, w:box.w/canvas.width*page.width, h:box.h/canvas.height*page.height});
}

export function register(): void {
  registerAction("compare", () => openDialog({ name: "compare" }));
  registerDialog("compare", (_dialog, handle, doc) => {
    handle.setBody(`<p>Выберите PDF для сравнения с текущим документом.</p><label>Другой PDF <input type="file" accept="application/pdf,.pdf"></label><label>Пароль текущей копии, если нужен <input id="currentPassword" type="password" autocomplete="off"></label><label>Пароль другого PDF, если нужен <input id="otherPassword" type="password" autocomplete="off"></label><button type="button" class="primary">Сравнить</button><div class="results" aria-live="polite"></div>`);
    const input=handle.root.querySelector<HTMLInputElement>('input[type="file"]')!;
    const button=handle.root.querySelector<HTMLButtonElement>("button")!;
    const results=handle.root.querySelector<HTMLElement>(".results")!;
    const sides=new Set<SideDocument>(); let closed=false;
    handle.signal.addEventListener("abort",()=>{closed=true; for(const side of sides) closeSide(side); sides.clear();},{once:true});
    const update = () => {
      button.hidden = button.disabled = !input.files?.length;
      for (const password of handle.root.querySelectorAll('input[type="password"]')) {
        password.closest("label")!.hidden = button.hidden;
      }
    };
    input.onchange = update;
    update();
    button.onclick=()=>void(async()=>{
      const file=input.files?.[0]; if(!file){results.textContent="Выберите PDF";return;}
      button.disabled=true; results.textContent="Сравнение документов…";
      try {
        const other=new Uint8Array(await file.arrayBuffer());
        const password=handle.root.querySelector<HTMLInputElement>("#otherPassword")!.value || undefined;
        const currentPassword=handle.root.querySelector<HTMLInputElement>("#currentPassword")!.value || undefined;
        const current=store.get().docs.find(item=>item.id===doc.id); if(!current||current.status!=="ready")return;
        const bytes=current.snapshot.view.revision===0 ? await runtimeOf(doc.id).client.originalBytes() : (await exportBytes(doc.id))?.bytes;
        if(!bytes||closed)return;
        const comparison=await runTask(doc.id,"Сравнение…",async()=>{const client=new EngineClient();try{await client.open(bytes,currentPassword);return await client.compareWith(other,password);}finally{client.dispose();}});
        if(!comparison||closed){if(!closed)results.textContent="Не удалось сравнить документы.";return;}
        const a=await openSide(bytes,currentPassword,MAX_PAGES); if(closed){closeSide(a);return;} sides.add(a);
        const b=await openSide(other,password,MAX_PAGES); if(closed){closeSide(b);return;} sides.add(b);
        const count=Math.min(comparison.pagesA,comparison.pagesB,MAX_PAGES); let checked=0; let reason=""; const start=performance.now();
        for(let i=0;i<count && !closed;i++) {
          if(performance.now()-start>MAX_SECONDS*1000){reason=`достигнут предел ${MAX_SECONDS} с между страницами`;break;}
          const left=a.pages[i],right=b.pages[i]; if(!left||!right){reason="страница недоступна";break;}
          let boxA:Rect|null=null,boxB:Rect|null=null,changed=false;
          if(Math.abs(left.width-right.width)>.5 || Math.abs(left.height-right.height)>.5){changed=true;}
          else {
            let ca:HTMLCanvasElement|null=null,cb:HTMLCanvasElement|null=null;
            try {
              const width=Math.min(thumbnailWidth(left),thumbnailWidth(right));
              ca=await sideThumbnail(a,i,width); if(closed)break;
              cb=await sideThumbnail(b,i,width); if(!ca||!cb || closed){reason="страница не отрисована";break;}
              if(ca.width!==cb.width||ca.height!==cb.height){changed=true;}
              else {
                const aa=ca.getContext("2d",{willReadFrequently:true})!.getImageData(0,0,ca.width,ca.height);
                const bb=cb.getContext("2d",{willReadFrequently:true})!.getImageData(0,0,cb.width,cb.height);
                const box=visualDiff(aa.data,bb.data,ca.width,ca.height);
                if(box){changed=true;boxA=pixelRect(box,ca,left);boxB=pixelRect(box,cb,right);}
              }
            } catch(error) {if(!closed){console.warn("[fude] visual comparison",error);reason=`не удалось отрисовать страницу ${i+1}`;}break;}
            finally {if(ca){ca.width=0;ca.height=0;} if(cb){cb.width=0;cb.height=0;}}
          }
          checked++;
          if(changed) comparison.changes.push({kind:"visual",pageA:i,pageB:i,before:"",after:"",rectsA:boxA?[boxA]:[],rectsB:boxB?[boxB]:[]});
          results.textContent=`Визуально проверено страниц: ${checked} из ${count}…`;
        }
        if(closed)return;
        const incomplete=checked<Math.min(comparison.pagesA,comparison.pagesB);
        const notice=`Визуально проверено ${checked} из ${Math.min(comparison.pagesA,comparison.pagesB)} пар страниц${reason ? `: ${reason}` : incomplete ? ` (предел ${MAX_PAGES} страниц)` : ""}. Проверка использует уменьшенные изображения и может пропустить мелкие детали; невидимые данные и действия PDF не сравниваются.`;
        const shown=comparison.changes.slice(0,MAX_PREVIEWS);
        results.innerHTML=`<p>${comparison.changes.length ? `Найдено изменений: ${comparison.changes.length}.` : "Различий в проверенном содержимом не найдено."} Страниц: ${comparison.pagesA} и ${comparison.pagesB}.</p><p>${esc(notice)}</p>${comparison.changes.length>shown.length?`<p>Показаны первые ${shown.length} изменений.</p>`:""}<div class="changes"></div>`;
        const changes=results.querySelector<HTMLElement>(".changes")!;
        for(const change of shown){
          const item=document.createElement("section");
          item.innerHTML=`<p>Страница ${change.pageA===null?"—":change.pageA+1} → ${change.pageB===null?"—":change.pageB+1}: ${esc(({added:"добавлено",removed:"удалено",modified:"изменено",images:"изменены изображения",visual:"визуальные отличия",pageAdded:"добавлена страница",pageRemoved:"удалена страница"} as Record<string,string>)[change.kind]??change.kind)}</p><div class="compare"><div class="pane old"><p>${esc(change.before)}</p></div><div class="pane new"><p>${esc(change.after)}</p></div></div>`;
          changes.append(item);
        }
        const renderSide=async(side:SideDocument,key:"pageA"|"pageB",selector:string)=>{
          for(const [index,item] of Array.from(changes.children).entries()){
            const change:ComparisonChange=shown[index],page=change[key],pane=item.querySelector(selector); if(page===null||page>=side.pages.length||!pane||closed)continue;
            try {const canvas=await sideThumbnail(side,page,thumbnailWidth(side.pages[page])); if(!canvas||closed)continue;
              const pageInfo=side.pages[page],ctx=canvas.getContext("2d")!,rects=key==="pageA"?change.rectsA:change.rectsB;
              ctx.fillStyle=key==="pageA"?"#e3294066":"#29aa6466";ctx.strokeStyle=key==="pageA"?"#c21b36":"#087d40";ctx.lineWidth=3;
              for(const rect of rects){const r=rectToView(info(pageInfo),rect),x=r.x/pageInfo.width*canvas.width,y=r.y/pageInfo.height*canvas.height,w=r.w/pageInfo.width*canvas.width,h=r.h/pageInfo.height*canvas.height;ctx.fillRect(x,y,w,h);ctx.strokeRect(x,y,w,h);}
              if(!rects.length)ctx.strokeRect(2,2,canvas.width-4,canvas.height-4); pane.prepend(canvas);
            } catch(error){console.warn("[fude] comparison preview",error);}
          }
        };
        await renderSide(a,"pageA",".old"); if(!closed) await renderSide(b,"pageB",".new");
      }catch(error){if(!closed){results.textContent="Не удалось завершить сравнение документов.";reportError(error);}}finally{for(const side of sides)closeSide(side);sides.clear();if(!closed)button.disabled=!input.files?.length;}
    })();
  });
}
