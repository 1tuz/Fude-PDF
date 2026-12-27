import { registerAction, registerDialog } from "./registry";
import { applyOp, currentDoc, goPage, openDialog, toast } from "../state/actions";
import { byId, esc } from "../ui/dom";
import { confirmButtons } from "../ui/dialog";
import type { Metadata } from "../engine/types";

export function register(): void {
  for (const name of ["metadata", "bookmarks"] as const) registerAction(name, () => openDialog({name}));
  registerDialog("metadata", (_dialog, handle, doc) => {
    const metadata = doc.snapshot.view.metadata;
    const fields: [keyof Metadata,string,string][] = [["title","Название","text"],["author","Автор","text"],["subject","Тема","text"],["keywords","Ключевые слова","text"],["created","Дата создания (ISO 8601)","text"],["modified","Дата изменения (ISO 8601)","text"]];
    handle.root.innerHTML = fields.map(([key,label,type]) => `<label>${label}<input type="${type}" id="meta-${key}" value="${esc(metadata[key] ?? "")}"></label>`).join("") + confirmButtons("saveMetadata","Сохранить");
    registerAction("saveMetadata", () => void (async () => { const next: Metadata = {}; for (const [key] of fields) next[key] = byId<HTMLInputElement>(`meta-${key}`).value.trim() || null; for (const key of ["created","modified"] as const) if (next[key] && Number.isNaN(Date.parse(next[key]!))) return toast("Проверьте дату в формате ISO 8601"); if(await applyOp(doc.id,{op:"setMetadata",args:{metadata:next}})) handle.close(); })());
  });
  registerDialog("bookmarks", (_dialog, handle, doc) => {
    let items = doc.snapshot.view.bookmarks.length ? [...doc.snapshot.view.bookmarks] : doc.snapshot.outline.flatMap(item => item.page !== null && doc.snapshot.view.pages[item.page] ? [{title:item.title, level:item.level, pageId:doc.snapshot.view.pages[item.page].id}] : []);
    const unresolved = doc.snapshot.outline.some(item => item.page === null || !doc.snapshot.view.pages[item.page]);
    const render = (): void => { handle.root.innerHTML = `<p>Закладки документа</p>${unresolved ? '<p>Некоторые закладки не ведут на доступную страницу и не будут сохранены при изменении списка.</p>' : ''}${items.map((b,i) => `<div class="row"><button data-action="bookmarkGo:${i}">${esc(b.title)}</button><button data-action="bookmarkDelete:${i}">Удалить</button></div>`).join("")}<label>Название новой закладки<input id="bookmarkTitle"></label>${confirmButtons("bookmarkAdd","Добавить текущую страницу")}`; };
    registerAction("bookmarkGo", arg => { const current = currentDoc(); if (!current) return; const bookmark = items[Number(arg)]; const index = current.snapshot.view.pages.findIndex(p => p.id === bookmark?.pageId); if (index >= 0) { handle.close(); goPage(current.id,index); } });
    registerAction("bookmarkDelete", arg => void (async () => { const current = currentDoc(); if (!current || current.id !== doc.id) return; const next = items.filter((_,i) => i !== Number(arg)); if(await applyOp(current.id,{op:"setBookmarks",args:{items:next}})) {items=next;render();} })());
    registerAction("bookmarkAdd", () => void (async () => { const current = currentDoc(); if (!current || current.id !== doc.id) return; const title = byId<HTMLInputElement>("bookmarkTitle").value.trim(); if (!title) return toast("Введите название закладки"); const pageId = current.snapshot.view.pages[current.page]?.id; if (pageId === undefined) return; const next=[...items,{title,pageId,level:0}]; if(await applyOp(current.id,{op:"setBookmarks",args:{items:next}})) {items=next;render();} })()); render();
  });
}
