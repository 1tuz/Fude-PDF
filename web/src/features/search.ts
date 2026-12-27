import type { Glyph, Overlay, Rect } from "../engine/types";
import { applyOp, currentDoc, glyphsFor, goPage, openDialog, reportError, store, toast } from "../state/actions";
import { getViewer } from "../shell/shell";
import { byId, esc } from "../ui/dom";
import { registerAction, registerDialog } from "./registry";
import { lineOf, lineRect, lineText, replaceLine } from "./text";

interface Match { pageId: number; line?: Glyph[]; object?: Overlay; rect: Rect; text: string; ocr?: boolean; }

export function register(): void {
  registerAction("search", () => openDialog({ name: "search" }));
  registerDialog("search", (dialog, handle, doc) => {
    const initial = dialog.name === "search" ? dialog.find ?? "" : "";
    handle.root.innerHTML = `<label>Найти<input id="findText" value="${esc(initial)}" autocomplete="off"></label><label>Заменить на<input id="replaceText" autocomplete="off"></label><label class="check"><input type="checkbox" id="matchCase">Учитывать регистр</label><p id="searchStatus">Введите текст для поиска.</p><div class="row"><button type="button" data-action="findPrevious">Назад</button><button type="button" data-action="findNext">Найти далее</button><button type="button" data-action="replaceOne">Заменить строку</button><button type="button" data-action="replaceAll">Заменить все</button></div><p class="hint">Поиск охватывает текст страниц, OCR и добавленные текстовые объекты. Строки страницы перезаписываются шрифтом Fude PDF; текст OCR можно только найти.</p>`;
    const query = byId<HTMLInputElement>("findText");
    const replacement = byId<HTMLInputElement>("replaceText");
    const status = byId("searchStatus");
    const sensitive = byId<HTMLInputElement>("matchCase");
    let matches: Match[] = [];
    let index = -1;
    let version = "";
    const scan = async () => {
      const current = currentDoc();
      if (!current || current.id !== doc.id) return;
      const key = `${current.snapshot.view.revision}|${query.value}|${sensitive.checked}`;
      if (key === version) return;
      version = key; matches = []; index = -1;
      const needle = sensitive.checked ? query.value : query.value.toLocaleLowerCase();
      if (!needle) { status.textContent = "Введите текст для поиска."; return; }
      for (const page of current.snapshot.view.pages) {
        for (const hidden of [false, true]) {
        const objects = (current.snapshot.view.objects[String(page.id)] ?? []).filter((object) => object.kind === "text");
        const glyphs = (await glyphsFor(doc.id, page.id)).filter((g) => g.hidden === hidden && !objects.some((object) => g.x < object.x + object.w && g.right > object.x && g.top < object.y + object.h && g.bottom > object.y)).map((g) => ({ ...g, hidden: false }));
        const seen = new Set<Glyph>();
        for (const glyph of glyphs) {
          if (seen.has(glyph)) continue;
          const line = lineOf(glyphs, glyph); line.forEach((g) => seen.add(g));
          const text = lineText(line);
          if ((sensitive.checked ? text : text.toLocaleLowerCase()).includes(needle)) matches.push({ pageId: page.id, line, text, rect: lineRect(line), ocr: hidden });
        }
        }
        for (const object of current.snapshot.view.objects[String(page.id)] ?? []) {
          if (object.kind !== "text" || !object.text) continue;
          if ((sensitive.checked ? object.text : object.text.toLocaleLowerCase()).includes(needle)) matches.push({ pageId: page.id, object, text: object.text, rect: object });
        }
      }
      status.textContent = matches.length ? `Найдено строк: ${matches.length}` : "Совпадений нет.";
    };
    const show = () => {
      if (index < 0 || !matches[index]) return;
      const match = matches[index];
      goPage(doc.id, doc.snapshot.view.pages.findIndex((p) => p.id === match.pageId));
      getViewer().setMarks(match.pageId, [{ kind: "now", rect: match.rect }]);
      status.textContent = `Результат ${index + 1} из ${matches.length}${match.ocr ? " · OCR, только поиск" : ""}`;
    };
    const clear = () => { for (const page of doc.snapshot.view.pages) getViewer().setMarks(page.id, []); };
    const find = (delta: number) => void scan().then(() => { if (!matches.length) return; clear(); index = index < 0 ? (delta > 0 ? 0 : matches.length - 1) : (index + delta + matches.length) % matches.length; show(); }).catch(reportError);
    registerAction("findNext", () => find(1)); registerAction("findPrevious", () => find(-1));
    const replace = (all: boolean) => void (async () => {
      await scan(); if (!matches.length || !query.value) return;
      const selected = all ? matches : [matches[index < 0 ? 0 : index]];
      const escaped = query.value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const pattern = new RegExp(escaped, sensitive.checked ? "g" : "gi");
      let skipped = 0;
      for (const match of selected) {
        if (match.ocr) { skipped++; continue; }
        const text = match.text.replace(pattern, () => replacement.value);
        const ok = match.object
          ? await applyOp(doc.id, { op: "updateObject", args: { pageId: match.pageId, object: { ...match.object, text } } })
          : await replaceLine(doc, match.pageId, match.line!, text);
        if (!ok) break;
      }
      if (skipped) toast(`Пропущено результатов OCR: ${skipped}. Измените слой распознавания отдельно.`, 6000);
      clear(); version = ""; await scan();
    })().catch(reportError);
    registerAction("replaceOne", () => replace(false)); registerAction("replaceAll", () => replace(true));
    const unsubscribe = store.subscribe((state) => {
      if (state.dialog?.name === "search" && state.active === doc.id) return;
      unsubscribe();
      if (state.active === doc.id) clear();
    });
    query.focus();
  });
}
