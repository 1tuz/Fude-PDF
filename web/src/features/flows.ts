import { EngineClient } from "../engine/client";
import type { Flow, FlowStep } from "../engine/types";
import { registerAction, registerDialog } from "./registry";
import { adoptSnapshot, currentDoc, openDialog, reportError, runtime, toast } from "../state/actions";
import { KEYS, settingsStorage } from "../state/storage";
import { saveFile } from "../ui/download";
import { byId, esc } from "../ui/dom";
import { note } from "../ui/dialog";

const choices: Record<string, {label:string; step:FlowStep}> = {
  rotate: {label:"Повернуть все страницы на 90°",step:{op:"rotateAll",args:{degrees:90}}},
  numbers: {label:"Добавить номера страниц",step:{op:"pageNumbers",args:{format:"{n} / {total}"}}},
  watermark: {label:"Добавить водяной знак «Копия»",step:{op:"watermark",args:{type:"text",text:"Копия"}}},
  flatten: {label:"Объединить поля и аннотации",step:{op:"flattenAll",args:{fields:true,annotations:true}}},
  metadata: {label:"Удалить метаданные",step:{op:"removeMetadata",args:{}}},
  compress: {label:"Сжать изображения",step:{op:"compress",args:{quality:75,maxDpi:150}}},
};
const storage = settingsStorage();
export function register(): void {
  registerAction("flows", () => openDialog({name:"flows"}));
  registerDialog("flows", (_dialog, handle) => {
    let steps: FlowStep[] = [];
    handle.root.innerHTML = `<label>Название<input id="flowName" value="Моя цепочка" maxlength="120"></label><label>Шаг<select id="flowChoice">${Object.entries(choices).map(([key,v])=>`<option value="${key}">${v.label}</option>`).join("")}</select></label><button data-action="flowAdd">Добавить шаг</button><div id="flowSteps"></div><div class="row"><button data-action="flowSave">Сохранить цепочку</button><button data-action="flowLoad">Загрузить сохранённую</button></div><label>Файлы для пакетной обработки<input id="flowFiles" type="file" accept="application/pdf,.pdf" multiple></label><label id="flowCredentials">Пароль файлов, если он одинаковый<input id="flowPassword" type="password" autocomplete="off"></label>${note("Без выбранных файлов цепочка применяется к открытому документу. Пакетные копии скачиваются отдельно; ошибки показываются для каждого файла.")}<button class="primary" data-action="flowRun">Запустить</button><div id="flowResults" aria-live="polite"></div>`;
    const name = byId<HTMLInputElement>("flowName");
    const filesInput = byId<HTMLInputElement>("flowFiles");
    const updateButtons = () => {
      const valid = !!name.value.trim() && steps.length > 0;
      byId("flowCredentials").hidden = !filesInput.files?.length;
      byId("flowFiles").closest("label")!.hidden = !steps.length && !filesInput.files?.length;
      handle.root.querySelector<HTMLButtonElement>('[data-action="flowSave"]')!.disabled = !valid;
      handle.root.querySelector<HTMLButtonElement>('[data-action="flowRun"]')!.disabled =
        !valid || (!filesInput.files?.length && currentDoc()?.status !== "ready");
      handle.root.querySelector<HTMLButtonElement>('[data-action="flowLoad"]')!.disabled = !storage.get<Flow | null>(KEYS.flows, null)?.steps?.length;
      for (const action of ["flowRun","flowSave","flowLoad"]) {
        const button = handle.root.querySelector<HTMLButtonElement>(`[data-action="${action}"]`)!;
        button.hidden = button.disabled;
      }
    };
    name.oninput = filesInput.onchange = updateButtons;
    const render=()=> { updateButtons(); byId("flowSteps").innerHTML=steps.map((step,i)=>`<div class="row"><span>${i+1}. ${esc(Object.values(choices).find(c=>c.step.op===step.op)?.label ?? step.op)}</span><button data-action="flowUp:${i}" ${i===0?"hidden disabled":""}>↑</button><button data-action="flowRemove:${i}">Удалить</button></div>`).join(""); };
    registerAction("flowAdd",()=>{steps.push(structuredClone(choices[byId<HTMLSelectElement>("flowChoice").value].step));render();});
    registerAction("flowRemove",arg=>{steps.splice(Number(arg),1);render();});
    registerAction("flowUp",arg=>{const i=Number(arg);if(i>0&&i<steps.length) [steps[i-1],steps[i]]=[steps[i],steps[i-1]];render();});
    const flow=():Flow=>({schema:1,name:byId<HTMLInputElement>("flowName").value.trim(),steps:structuredClone(steps)});
    registerAction("flowSave",()=>{const value=flow();if(!value.name||!value.steps.length)return toast("Укажите название и добавьте шаги");if(!storage.set(KEYS.flows,value)) return toast("Браузер не разрешил сохранить цепочку");updateButtons();try { if (!window.localStorage.getItem(KEYS.flows)) return toast("Браузер не разрешил постоянное хранение: цепочка останется только до закрытия вкладки"); } catch { return toast("Браузер не разрешил постоянное хранение: цепочка останется только до закрытия вкладки"); } toast("Цепочка сохранена");});
    registerAction("flowLoad",()=>{const value=storage.get<Flow|null>(KEYS.flows,null);if(!value || value.schema!==1 || !Array.isArray(value.steps))return toast("Сохранённой цепочки нет");byId<HTMLInputElement>("flowName").value=value.name;steps=value.steps;render();});
    registerAction("flowRun",()=>void (async()=>{
      const value=flow();if(!value.name||!value.steps.length)return toast("Укажите название и добавьте шаги");const files=Array.from(byId<HTMLInputElement>("flowFiles").files??[]);const password=byId<HTMLInputElement>("flowPassword").value || undefined;const results=byId("flowResults");results.textContent="Обработка…";
      if(!files.length){const doc=currentDoc();if(!doc){results.textContent="Откройте документ или выберите файлы";return;}try{const result=await runtime(doc.id).client.runFlow(value);adoptSnapshot(doc.id,result.snapshot);results.textContent=result.error?`Шаг ${result.error.step}: ${result.error.message}. Выполнено шагов: ${result.done}`:`Выполнено шагов: ${result.done}`;}catch(error){reportError(error);results.textContent="Цепочку выполнить не удалось";}return;}
      const messages:string[]=[];for(const file of files){const client=new EngineClient();try{await client.open(new Uint8Array(await file.arrayBuffer()),password);const result=await client.runFlow(value);if(result.error){messages.push(`${file.name}: шаг ${result.error.step}: ${result.error.message}`);continue;}const out=await client.export();saveFile({bytes:out.bytes,name:file.name.replace(/\.pdf$/i,"")+"-flow.pdf",mime:"application/pdf"});messages.push(`${file.name}: готово${out.value.warnings.length ? `; ${out.value.warnings.join("; ")}` : ""}`);}catch(error){messages.push(`${file.name}: ${error && typeof error === "object" && "message" in error ? String(error.message) : "ошибка обработки"}`);}finally{client.dispose();results.textContent=messages.join("\n");}}
    })());render();
  });
}
