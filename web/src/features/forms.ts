import type { Field, FieldType, Rect } from "../engine/types";
import { applyOp, currentDoc, glyphsFor, goPage, openDialog, reportError, toast, updateDoc } from "../state/actions";
import { hooks } from "../viewer/interactions";
import { byId, esc } from "../ui/dom";
import { confirmButtons, currentDialog } from "../ui/dialog";
import { registerAction, registerDialog } from "./registry";

export function register(): void {
  hooks.fieldType = () => currentDoc()?.fieldType ?? null;
  hooks.addField = (doc, pageId, rect: Rect) => {
    const type = doc.fieldType as FieldType;
    if (!["text", "checkbox", "radio", "combobox", "list"].includes(type)) return;
    openDialog({ name: "fields" });
    const handle = currentDialog();
    if (!handle) return;
    handle.setTitle("Новое поле формы");
    handle.root.innerHTML = `<label>Имя поля<input id="fieldName" maxlength="200"></label>${type === "combobox" || type === "list" ? '<label>Варианты, каждый с новой строки<textarea id="fieldOptions" rows="4"></textarea></label>' : ""}${type === "radio" || type === "checkbox" ? '<label>Значение при выборе<input id="fieldExport" value="Yes"></label>' : ""}${type === "text" ? '<label class="check"><input type="checkbox" id="fieldMultiline">Несколько строк</label>' : ""}${confirmButtons("createField", "Добавить")}`;
    byId<HTMLInputElement>("fieldName").focus();
    registerAction("createField", () => void (async () => {
      const name = byId<HTMLInputElement>("fieldName").value.trim();
      if (!name) return toast("Введите имя поля");
      if (doc.snapshot.view.fields.some(([, field]) => field.name === name && (type !== "radio" || field.type !== "radio"))) return toast("Поле с таким именем уже существует");
      const options = handle.root.querySelector<HTMLTextAreaElement>("#fieldOptions")?.value.split("\n").map((s) => s.trim()).filter(Boolean);
      if (options && !options.length) return toast("Добавьте хотя бы один вариант");
      const field: Field = { name, type, ...rect, options, export: handle.root.querySelector<HTMLInputElement>("#fieldExport")?.value.trim() || undefined, multiline: handle.root.querySelector<HTMLInputElement>("#fieldMultiline")?.checked };
      if (await applyOp(doc.id, { op: "addFields", args: { pageId, fields: [field] } })) {
        updateDoc(doc.id, (item) => ({ ...item, tool: "pointer", fieldType: null }));
        handle.close();
      }
    })());
  };
  registerDialog("fields", (_dialog, handle, doc) => {
    handle.root.innerHTML = `<p>Выберите тип поля на панели и нарисуйте его на странице. Существующие поля можно заполнять в режиме указателя.</p><button type="button" data-action="detectFields">Найти подчёркнутые места</button><div id="fieldCandidates"></div><button type="button" class="primary" data-action="fieldList">Список полей (${doc.snapshot.view.fields.length})</button>`;
    registerAction("detectFields", () => void (async () => {
      const candidates: { pageId: number; rect: Rect }[] = [];
      for (const page of doc.snapshot.view.pages) {
        const glyphs = (await glyphsFor(doc.id, page.id)).filter((g) => !g.hidden && /^_+$/.test(g.ch)).sort((a, b) => a.top - b.top || a.x - b.x);
        let run: typeof glyphs = [];
        const add = () => {
          if (run.reduce((n, g) => n + g.ch.length, 0) < 3) return;
          const first = run[0], last = run[run.length - 1];
          const rect = { x: first.x, y: Math.max(0, first.bottom - Math.max(18, first.size * 1.4)), w: last.right - first.x, h: Math.max(18, first.size * 1.4) };
          if (!doc.snapshot.view.fields.some(([id, field]) => id === page.id && field.x < rect.x + rect.w && field.x + field.w > rect.x && field.y < rect.y + rect.h && field.y + field.h > rect.y)) candidates.push({ pageId: page.id, rect });
        };
        for (const glyph of glyphs) {
          const previous = run[run.length - 1];
          if (previous && (Math.abs(previous.bottom - glyph.bottom) > glyph.size * 0.3 || glyph.x - previous.right > glyph.size * 0.5)) { add(); run = []; }
          run.push(glyph);
        }
        add();
      }
      if (currentDialog() !== handle) return;
      byId("fieldCandidates").innerHTML = candidates.length ? `<p>Проверьте найденные места и добавьте нужные поля:</p>${candidates.map((candidate, i) => `<button type="button" class="entry" data-action="addDetectedField:${i}">Добавить поле · страница ${doc.snapshot.view.pages.findIndex((p) => p.id === candidate.pageId) + 1}</button>`).join("")}` : "<p>Подчёркнутых мест не найдено. Поля можно нарисовать вручную.</p>";
      registerAction("addDetectedField", (arg, _event, element) => void (async () => {
        const candidate = candidates[Number(arg)]; if (!candidate) return;
        const current = currentDoc(); if (!current || current.id !== doc.id) return;
        let number = current.snapshot.view.fields.length + 1;
        while (current.snapshot.view.fields.some(([, field]) => field.name === `Поле ${number}`)) number++;
        if (await applyOp(doc.id, { op: "addFields", args: { pageId: candidate.pageId, fields: [{ name: `Поле ${number}`, type: "text", ...candidate.rect }] } })) { element.remove(); goPage(doc.id, doc.snapshot.view.pages.findIndex((p) => p.id === candidate.pageId)); }
      })());
    })().catch(reportError));
  });
  registerDialog("fieldList", (_dialog, handle, doc) => {
    const fields = doc.snapshot.view.fields;
    handle.root.innerHTML = fields.length ? fields.map(([pageId, field], index) => `<div class="row"><button type="button" class="entry grow" data-action="fieldGo:${index}">${esc(field.name)} · страница ${doc.snapshot.view.pages.findIndex((p) => p.id === pageId) + 1}</button><button type="button" data-action="fieldEdit:${index}" aria-label="Изменить ${esc(field.name)}">Изменить</button><button type="button" data-action="fieldDelete:${index}" aria-label="Удалить ${esc(field.name)}">Удалить</button></div>`).join("") : "<p>Полей в документе нет.</p>";
    registerAction("fieldGo", (arg) => { const item = fields[Number(arg)]; if (item) { goPage(doc.id, doc.snapshot.view.pages.findIndex((p) => p.id === item[0])); handle.close(); } });
    registerAction("fieldEdit", (arg) => {
      const item = fields[Number(arg)]; if (!item) return;
      const field = item[1];
      handle.setTitle(`Поле «${field.name}»`);
      const input = field.type === "checkbox" || field.type === "radio"
        ? `<label class="check"><input type="checkbox" id="fieldValue" ${field.value ? "checked" : ""}>Выбрано</label>`
        : field.type === "combobox" || field.type === "list"
          ? `<label>Значение<select id="fieldValue"><option value="">—</option>${(field.options ?? []).map((option) => `<option value="${esc(option)}" ${option === field.value ? "selected" : ""}>${esc(option)}</option>`).join("")}</select></label>`
          : `<label>Значение<textarea id="fieldValue" rows="3">${esc(field.value ?? "")}</textarea></label>`;
      handle.root.innerHTML = `${input}${confirmButtons("saveFieldValue", "Применить")}`;
      registerAction("saveFieldValue", () => void (async () => {
        const control = byId<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>("fieldValue");
        const value = control instanceof HTMLInputElement && control.type === "checkbox" ? (control.checked ? field.export ?? "Yes" : "") : control.value;
        if (await applyOp(doc.id, { op: "setFieldValue", args: { name: field.name, value, export: field.export ?? null } })) { handle.close(); openDialog({ name: "fieldList" }); }
      })());
    });
    registerAction("fieldDelete", (arg) => void (async () => { const item = fields[Number(arg)]; if (!item || !window.confirm(`Удалить поле «${item[1].name}»?`)) return; if (await applyOp(doc.id, { op: "removeFields", args: { names: [item[1].name] } })) { handle.close(); openDialog({ name: "fieldList" }); } })());
  });
  registerAction("fields", () => openDialog({ name: "fields" }));
  registerAction("fieldList", () => { currentDialog()?.close(); openDialog({ name: "fieldList" }); });
}
