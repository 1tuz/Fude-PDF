import { EngineClient } from "../engine/client";
import { isEngineError, type Overlay, type Rect } from "../engine/types";
import { applyOp, currentDoc, exportBytes, glyphsFor, goPage, openDialog, reportError, setTool, store, toast, updateSettings } from "../state/actions";
import { esc } from "../ui/dom";
import { currentDialog } from "../ui/dialog";
import { findRedactionMatches } from "./redact-match";
import { getViewer } from "../shell/shell";
import { hooks } from "../viewer/interactions";
import { registerAction, registerDialog } from "./registry";

type Candidate = { pageId: number; rect: Rect; checked: boolean; context: string };
const proposals = new Map<number, { revision: number; query: string; matches: Candidate[] }>();
const regions = new Map<number, Map<number, Rect[]>>();
const regionRevisions = new Map<number, number>();
function draw(docId: number): void {
  const doc = currentDoc(); if (!doc || doc.id !== docId) return;
  const proposal = proposals.get(docId);
  for (const page of doc.snapshot.view.pages) getViewer().setMarks(page.id, [
    ...(regions.get(docId)?.get(page.id) ?? []).map((rect) => ({ kind: "redact" as const, rect })),
    ...(proposal?.revision === doc.snapshot.view.revision ? proposal.matches.filter((item) => item.pageId === page.id).map((item) => ({ kind: item.checked ? "now" as const : "suggest" as const, rect: item.rect })) : []),
  ]);
}
export function register(): void {
  store.subscribe((state) => {
    for (const id of proposals.keys()) if (!state.docs.some((doc) => doc.id === id)) proposals.delete(id);
    for (const id of regions.keys()) if (!state.docs.some((doc) => doc.id === id)) { regions.delete(id); regionRevisions.delete(id); }
  });
  registerAction("redact", () => openDialog({ name: "redact" }));
  hooks.addRedaction = (doc, pageId, rect) => {
    if (regions.has(doc.id) && regionRevisions.get(doc.id) !== doc.snapshot.view.revision) {
      regions.delete(doc.id); regionRevisions.delete(doc.id);
      toast("Документ изменился: прежние области удалены. Проверьте новую область.", 6000);
    }
    if (!regions.has(doc.id)) { regions.set(doc.id, new Map()); regionRevisions.set(doc.id, doc.snapshot.view.revision); }
    const pages = regions.get(doc.id)!;
    pages.set(pageId, [...(pages.get(pageId) ?? []), rect]);
    draw(doc.id);
    openDialog({ name: "redact", apply: true });
  };
  registerDialog("redact", (_dialog, handle, doc) => {
    if (proposals.has(doc.id) && proposals.get(doc.id)?.revision !== doc.snapshot.view.revision) { proposals.delete(doc.id); draw(doc.id); }
    const proposal = proposals.get(doc.id);
    const count = [...(regions.get(doc.id)?.values() ?? [])].reduce((n, items) => n + items.length, 0);
    handle.root.innerHTML = `<label>Найти повторяющийся текст<input id="redactQuery" autocomplete="off" value="${esc(proposal?.query ?? "")}"></label><label class="check"><input type="checkbox" id="redactCase">Учитывать регистр</label><button type="button" data-action="redactFind">Найти совпадения</button><div id="redactMatches">${proposal ? (proposal.matches.length ? `<p>Найдено: ${proposal.matches.length}. Отметьте совпадения, которые нужно удалить. Текстовые объекты при пересечении могут удаляться целиком; области со сканами и изображениями могут требовать дополнительной проверки.</p>${proposal.matches.map((item, index) => `<div class="row"><label class="check grow"><input type="checkbox" data-action="redactToggle:${index}" ${item.checked ? "checked" : ""}>Страница ${doc.snapshot.view.pages.findIndex((p) => p.id === item.pageId) + 1} · <span data-i18n-user>${esc(item.context)}</span></label><button type="button" data-action="redactLocate:${index}">Показать</button></div>`).join("")}<button type="button" data-action="redactAddMatches">Добавить отмеченные области</button>` : "<p>Совпадений нет.</p>") : ""}</div><label>Вид метки<select id="redactMarker"><option value="black">Чёрная</option><option value="white">Белая</option><option value="none">Без метки</option></select></label><p>Метка добавляется только после удаления и проверки. Отмена меток и удаления выполняется отдельными шагами; после отмены удаления исходные данные вернутся.</p><p>Выделите прямоугольником данные на странице. После применения движок удалит содержимое в этих областях.</p><p>Областей выбрано: ${count}. Проверьте сохранённую копию перед передачей: автоматическая проверка извлекаемого текста не обнаруживает все виды скрытых данных.</p>${store.get().settings.recovery ? '<label class="check"><input type="checkbox" id="deleteRecovery">Удалить все копии восстановления и отключить их создание</label><p>Копии восстановления содержат исходные файлы и могут содержать удаляемые данные.</p>' : ''}<p>Исходный файл на устройстве остаётся без изменений; сохраните обработанную копию отдельно.</p><div class="row"><button type="button" data-action="redactDraw">Выделить область</button>${count ? '<button type="button" data-action="redactClear">Очистить</button><button type="button" class="primary" data-action="redactApply">Удалить данные</button>' : ""}</div>`;
    registerAction("redactFind", () => void (async () => {
      const input = handle.root.querySelector<HTMLInputElement>("#redactQuery")!;
      const query = input.value;
      if (!query.trim()) { toast("Введите текст для поиска"); input.focus(); return; }
      const revision = currentDoc()?.snapshot.view.revision;
      if (revision !== doc.snapshot.view.revision) { toast("Документ изменился. Откройте инструмент заново."); return; }
      const matches: Candidate[] = [];
      const sensitive = handle.root.querySelector<HTMLInputElement>("#redactCase")!.checked;
      for (const page of doc.snapshot.view.pages) {
        const glyphs = await glyphsFor(doc.id, page.id);
        if (currentDoc()?.id !== doc.id || currentDoc()?.snapshot.view.revision !== revision || currentDialog() !== handle) return;
        for (const match of findRedactionMatches(glyphs, query, sensitive)) matches.push({ pageId: page.id, rect: match.rect, context: match.context, checked: false });
      }
      proposals.set(doc.id, { revision, query, matches });
      draw(doc.id);
      handle.close(); openDialog({ name: "redact" });
    })().catch(reportError));
    registerAction("redactToggle", (arg, _event, element) => {
      const candidate = proposals.get(doc.id)?.matches[Number(arg)];
      if (candidate) { candidate.checked = (element as HTMLInputElement).checked; draw(doc.id); }
    });
    registerAction("redactLocate", (arg) => {
      const candidate = proposals.get(doc.id)?.matches[Number(arg)]; if (!candidate) return;
      goPage(doc.id, doc.snapshot.view.pages.findIndex((page) => page.id === candidate.pageId));
      handle.close(); toast("Откройте удаление данных снова, чтобы подтвердить совпадения", 5000);
    });
    registerAction("redactAddMatches", () => {
      const found = proposals.get(doc.id);
      if (!found || currentDoc()?.snapshot.view.revision !== found.revision) { proposals.delete(doc.id); toast("Документ изменился. Повторите поиск."); return; }
      const selected = found.matches.filter((item) => item.checked);
      if (!selected.length) { toast("Отметьте хотя бы одно совпадение"); return; }
      if (regions.has(doc.id) && regionRevisions.get(doc.id) !== found.revision) { toast("Документ изменился. Очистите прежние области и найдите совпадения снова.", 6000); return; }
      if (!regions.has(doc.id)) { regions.set(doc.id, new Map()); regionRevisions.set(doc.id, found.revision); }
      const pages = regions.get(doc.id)!;
      for (const item of selected) pages.set(item.pageId, [...(pages.get(item.pageId) ?? []), item.rect]);
      proposals.delete(doc.id); draw(doc.id); handle.close(); openDialog({ name: "redact" });
    });
    registerAction("redactDraw", () => { setTool(doc.id, "redact"); handle.close(); toast("Выделите область на странице"); });
    registerAction("redactClear", () => { regions.delete(doc.id); regionRevisions.delete(doc.id); proposals.delete(doc.id); draw(doc.id); handle.close(); openDialog({ name: "redact" }); });
    let applying = false;
    registerAction("redactApply", () => void (async () => {
      if (applying) return;
      const pages = regions.get(doc.id); if (!pages?.size) return;
      const current = currentDoc();
      if (!current || current.id !== doc.id) return;
      if (regionRevisions.get(doc.id) !== current.snapshot.view.revision) { toast("Документ изменился. Очистите области и выделите их заново.", 7000); return; }
      if (current.snapshot.view.fields.some(([pageId, field]) => (pages.get(pageId) ?? []).some((r) => field.x < r.x + r.w && field.x + field.w > r.x && field.y < r.y + r.h && field.y + field.h > r.y))) {
        toast("Область пересекает поле формы. Сначала удалите поле целиком в списке полей.", 9000);
        return;
      }
      if (!window.confirm("Удалить содержимое выбранных областей? Сохраните отдельную копию после проверки.")) return;
      const selected = [...pages].map(([pageId, rects]) => ({ pageId, rects: rects.map((rect) => ({ ...rect })) }));
      const marker = handle.root.querySelector<HTMLSelectElement>("#redactMarker")!.value;
      const deleteRecovery = handle.root.querySelector<HTMLInputElement>("#deleteRecovery")?.checked;
      // Keep the modal open until the deletion and all marks are recorded in order.
      // Then undo must remove every mark before it can restore the deleted content.
      applying = true;
      const progress = document.createElement("p");
      progress.setAttribute("role", "status");
      progress.textContent = "Удаление данных и проверка…";
      handle.root.prepend(progress);
      const block = (event: Event) => { event.preventDefault(); event.stopImmediatePropagation(); };
      for (const name of ["click", "keydown", "cancel"]) handle.modal.addEventListener(name, block, true);
      try {
        if (deleteRecovery) {
          updateSettings({ recovery: false });
          if (!(await (await import("../state/recovery")).clearRecovery())) return;
        }
        if (!(await applyOp(doc.id, { op: "redact", args: { regions: selected } }))) return;
        regions.delete(doc.id); regionRevisions.delete(doc.id); proposals.delete(doc.id); draw(doc.id); setTool(doc.id, "pointer");
        const output = await exportBytes(doc.id);
        if (!output || output.report.checks.some((check) => !check.ok)) {
          handle.close(); toast("Данные удалены, но копию проверить не удалось; метки не добавлены.", 9000); return;
        }
        const verifier = new EngineClient();
        try {
          let snapshot;
          try { snapshot = await verifier.open(output.bytes); }
          catch (error) {
            if (!isEngineError(error) || error.code !== "password") throw error;
            const password = window.prompt("Введите пароль сохранённой копии для проверки удаления");
            if (password === null) throw new Error("Проверка отменена");
            snapshot = await verifier.open(output.bytes, password);
          }
          for (const entry of selected) {
            const pageIndex = doc.snapshot.view.pages.findIndex((p) => p.id === entry.pageId);
            const page = snapshot.view.pages[pageIndex]; if (!page) throw new Error("Не найдена страница для проверки");
            const glyphs = await verifier.pageText(page.id);
            if (glyphs.some((g) => entry.rects.some((r) => g.x < r.x + r.w && g.right > r.x && g.top < r.y + r.h && g.bottom > r.y))) throw new Error("В удалённой области найден текст");
          }
        } catch (error) {
          reportError(error); handle.close(); toast("Данные удалены, но проверка не пройдена; метки не добавлены. Не передавайте документ.", 9000); return;
        } finally { verifier.dispose(); }
        if (marker === "black" || marker === "white") {
          const fill = marker === "black" ? "#000000" : "#ffffff";
          for (const entry of selected) {
            const objects: Overlay[] = entry.rects.map((rect) => ({ id: 0, kind: "square", ...rect, fill, stroke: "none", strokeWidth: 0, opacity: 100, angle: 0 }));
            if (!(await applyOp(doc.id, { op: "addObjects", args: { pageId: entry.pageId, objects } }))) {
              handle.close(); toast("Данные удалены, но часть меток не добавлена. Проверьте документ.", 9000); return;
            }
          }
        }
        handle.close();
        toast("Извлекаемый текст в областях не найден. Проверьте сохранённую копию.", 9000);
      } finally {
        applying = false;
        progress.remove();
        for (const name of ["click", "keydown", "cancel"]) handle.modal.removeEventListener(name, block, true);
      }
    })().catch(reportError));
  });
}
