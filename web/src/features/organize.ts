import { EngineClient } from "../engine/client";
import { saveFile } from "../ui/download";
import { registerAction, registerDialog } from "./registry";
import { addSource, adoptSnapshot, applyOp, currentDoc, exportBytes, openDialog, openDocument, refreshBase, reportError, runtime, toast } from "../state/actions";
import { byId, esc } from "../ui/dom";
import { confirmButtons, note } from "../ui/dialog";
import type { DialogState } from "../state/store";

export function register(): void {
  for (const name of ["organize", "rotate", "split", "merge"] as const) registerAction(name, () => openDialog({ name }));
  registerDialog("organize", (_dialog, handle, doc) => {
    const render = (): void => {
      const current = currentDoc(); if (!current) return;
      handle.root.innerHTML = `<p>Перетащите страницу или используйте стрелки, чтобы изменить порядок.</p><div>${current.snapshot.view.pages.map((p, i) => `<div class="row" draggable="true" data-page-id="${p.id}"><span>${i + 1}. Страница</span><button data-action="orgUp:${p.id}" ${i === 0 ? "hidden disabled" : ""}>↑</button><button data-action="orgDown:${p.id}" ${i === current.snapshot.view.pages.length - 1 ? "hidden disabled" : ""}>↓</button><button data-action="orgRotate:${p.id}">Повернуть</button><button data-action="orgDuplicate:${p.id}">Копировать</button><button data-action="orgDelete:${p.id}" ${current.snapshot.view.pages.length === 1 ? "hidden disabled" : ""}>Удалить</button></div>`).join("")}</div>`;
      let dragged: number | null = null;
      for (const row of handle.root.querySelectorAll<HTMLElement>("[data-page-id]")) {
        row.addEventListener("dragstart", event => { dragged = Number(row.dataset.pageId); event.dataTransfer?.setData("text/plain", String(dragged)); });
        row.addEventListener("dragover", event => { if (dragged !== null) { event.preventDefault(); event.stopPropagation(); } });
        row.addEventListener("drop", event => { event.preventDefault(); event.stopPropagation(); const id = dragged; dragged = null; const before = Number(row.dataset.pageId); if (id === null || id === before) return; void applyOp(doc.id, {op:"movePages", args:{pageIds:[id], before}}).then(result => { if (result) render(); }); });
        row.addEventListener("dragend", () => { dragged = null; });
      }
    };
    for (const action of ["Up", "Down", "Rotate", "Duplicate", "Delete"]) registerAction(`org${action}`, (arg) => void (async () => {
      const current = currentDoc(); if (!current || current.id !== doc.id) return;
      const pages = current.snapshot.view.pages; const id = Number(arg); const index = pages.findIndex(p => p.id === id); if (index < 0) return;
      if (action === "Delete" && (pages.length < 2 || !window.confirm("Удалить страницу из документа?"))) return;
      const op = action === "Rotate" ? { op: "rotatePages" as const, args: { pageIds: [id], degrees: 90 } } : action === "Duplicate" ? { op: "duplicatePages" as const, args: { pageIds: [id] } } : action === "Delete" ? { op: "deletePages" as const, args: { pageIds: [id] } } : { op: "movePages" as const, args: { pageIds: [id], before: action === "Up" ? pages[index - 1]?.id : pages[index + 2]?.id ?? null } };
      if (await applyOp(current.id, op)) render();
    })());
    render();
  });
  registerDialog("rotate", (dialog, handle, doc) => {
    const selected = (dialog as Extract<DialogState, {name:"rotate"}>).pages;
    handle.root.innerHTML = `<label>Страницы (например, 1, 3-5; пусто — все)<input id="pageRange" value="${selected ? selected.map(id => doc.snapshot.view.pages.findIndex(p => p.id === id) + 1).join(", ") : ""}"></label><label>Поворот<select id="rotation"><option value="90">90° по часовой</option><option value="180">180°</option><option value="270">90° против часовой</option></select></label>${confirmButtons("doRotate", "Повернуть")}`;
    registerAction("doRotate", () => void (async () => { const ids = parsePages(byId<HTMLInputElement>("pageRange").value, doc.snapshot.view.pages.map(p => p.id)); if (!ids) return; if (await applyOp(doc.id, {op:"rotatePages", args:{pageIds:ids, degrees:Number(byId<HTMLSelectElement>("rotation").value)}})) handle.close(); })());
  });
  registerDialog("split", (dialog, handle, doc) => {
    const selected = (dialog as Extract<DialogState, {name:"split"}>).pages;
    handle.root.innerHTML = `<label>Страница<input id="splitPage" type="number" min="1" max="${doc.snapshot.view.pages.length}" value="${selected?.length ? doc.snapshot.view.pages.findIndex(p => p.id === selected[0]) + 1 : doc.page + 1}"></label><label>Разрез<select id="splitAxis"><option value="vertical">Вертикальный</option><option value="horizontal">Горизонтальный</option></select></label><label>Позиция, % от левого или верхнего края<input id="splitAt" type="number" min="1" max="99" value="50"></label>${note("Страница заменится двумя частями. Действие можно отменить.")}${confirmButtons("doSplit", "Разрезать")}<hr><label>Страницы для отдельной копии (например, 1, 3-5)<input id="extractRange" value="${selected ? selected.map(id => doc.snapshot.view.pages.findIndex(p => p.id === id) + 1).join(", ") : ""}"></label><label>Пароль сохранённой копии, если она защищена<input id="extractPassword" type="password" autocomplete="off"></label><button data-action="downloadExtractedPages">Скачать выбранные страницы</button>`;
    registerAction("downloadExtractedPages", () => void (async () => {
      const range = byId<HTMLInputElement>("extractRange").value.trim(); if (!range) return toast("Укажите страницы для копии");
      const ids = parsePages(range, doc.snapshot.view.pages.map(p => p.id)); if (!ids) return;
      const exported = await exportBytes(doc.id); if (!exported) return;
      const client = new EngineClient();
      try { const snapshot = await client.open(exported.bytes, byId<HTMLInputElement>("extractPassword").value || undefined); const positions = new Set(ids.map(id => doc.snapshot.view.pages.findIndex(p => p.id === id))); const remove = snapshot.view.pages.filter((_, i) => !positions.has(i)).map(p => p.id); if (remove.length) await client.apply({op:"deletePages",args:{pageIds:remove}}); const result = await client.export(); saveFile({bytes:result.bytes, name:doc.name.replace(/\.pdf$/i, "") + "-pages.pdf", mime:"application/pdf"}); toast("Копия страниц скачана"); } catch (error) { reportError(error); } finally { client.dispose(); }
    })());
    registerAction("doSplit", () => void (async () => { const page = doc.snapshot.view.pages[Number(byId<HTMLInputElement>("splitPage").value)-1]; const axis = byId<HTMLSelectElement>("splitAxis").value as "vertical"|"horizontal"; const at = Number(byId<HTMLInputElement>("splitAt").value); if (!page || !Number.isFinite(at) || at <= 0 || at >= 100) return toast("Укажите точку внутри страницы"); if(await applyOp(doc.id,{op:"splitPage",args:{pageId:page.id,axis,at:at / 100}})) handle.close(); })());
  });
  registerDialog("merge", (dialog, handle) => {
    const initial = (dialog as Extract<DialogState, {name:"merge"}>).files?.map(item => item.file) ?? [];
    let files = initial;
    handle.root.innerHTML = `<label>PDF в порядке объединения<input type="file" id="mergeFiles" accept="application/pdf,.pdf" multiple></label><p id="mergeList"></p><label id="mergeCredentials">Пароль выбранных файлов, если он одинаковый<input id="mergePassword" type="password" autocomplete="off"></label><p id="mergeHint" role="status"></p>${confirmButtons("doMerge", "Объединить")}`;
    const minimum = currentDoc()?.status === "ready" ? 1 : 2;
    const list = byId("mergeList"); const render = () => {
      const submit = handle.root.querySelector<HTMLButtonElement>('[data-action="doMerge"]')!;
      submit.hidden = submit.disabled = files.length < minimum;
      byId("mergeCredentials").hidden = !files.length;
      byId("mergeHint").textContent = minimum === 1 ? "Страницы добавятся в конец открытого документа." :
        !files.length ? "Выберите два PDF или больше." : files.length === 1 ? "Добавьте ещё один PDF." : "Объедините файлы в указанном порядке.";
      list.innerHTML = files.map((f,i) => `<span>${esc(f.name)} <button type="button" data-action="mergeUp:${i}" ${i === 0 ? "hidden disabled" : ""}>↑</button> <button type="button" data-action="mergeRemove:${i}">Удалить</button></span><br>`).join(""); }; render();
    registerAction("mergeUp", arg => { const i = Number(arg); if (i > 0 && i < files.length) [files[i-1], files[i]] = [files[i], files[i-1]]; render(); });
    registerAction("mergeRemove", arg => { files.splice(Number(arg), 1); render(); });
    byId<HTMLInputElement>("mergeFiles").onchange = e => { files.push(...Array.from((e.target as HTMLInputElement).files ?? [])); (e.target as HTMLInputElement).value = ""; render(); };
    registerAction("doMerge", () => void (async () => {
      if (files.length < minimum) return;
      try { const password = byId<HTMLInputElement>("mergePassword").value || undefined; let doc = currentDoc(); let start = 0;
        if (!doc) { const id = await openDocument({bytes:new Uint8Array(await files[0].arrayBuffer()),name:files[0].name}, {password}); doc = currentDoc(); if (!doc || doc.id !== id || doc.status !== "ready") return; start = 1; }
        for (const file of files.slice(start)) { const source = await addSource(doc.id, new Uint8Array(await file.arrayBuffer()), password); if (!source) return; const result = await runtime(doc.id).client.insertPages(source.source, null, source.pages.map((_, i) => i)); adoptSnapshot(doc.id, result.snapshot); await refreshBase(doc.id); }
        handle.close(); toast("Страницы добавлены");
      } catch (error) { reportError(error); }
    })());
  });
}

export function parsePages(value: string, pages: number[]): number[] | null {
  if (!value.trim()) return pages.slice();
  const result = new Set<number>();
  for (const part of value.split(",")) { const match = part.trim().match(/^(\d+)(?:\s*-\s*(\d+))?$/); if (!match) { toast("Проверьте диапазон страниц"); return null; } const first = Number(match[1]), last = Number(match[2] ?? match[1]); if (first < 1 || last < first || last > pages.length) { toast("Страница вне диапазона документа"); return null; } for (let i=first; i<=last; i++) result.add(pages[i-1]); }
  return [...result];
}
