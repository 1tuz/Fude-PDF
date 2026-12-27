// The inspector: properties of the selected object, or of the page when nothing is
// selected. Every change is one `updateObject` command; sliders preview while dragging.
import type { Overlay } from "../engine/types";
import { registerAction } from "../features/registry";
import { applyOp, currentDoc, goPage, openDialog, runtime, select, toast } from "../state/actions";
import { type DocState, objectsOf, selectedObject } from "../state/store";
import { button, byId, esc, filler, icon, saveBlob } from "../ui/dom";
import type { Viewer } from "../viewer/viewer";
import { viewSize } from "../viewer/geometry";

const INK = "#142947";
const COLORS: [string, string][] = [
  [INK, "Синий"],
  ["#111111", "Чёрный"],
  ["#767986", "Серый"],
  ["#d64636", "Красный"],
  ["#dc8319", "Оранжевый"],
  ["#168463", "Зелёный"],
  ["#6242dc", "Фиолетовый"],
];
const MARK_COLORS: [string, string][] = [
  ["#ffce17", "Жёлтый"],
  ["#8fe05a", "Зелёный"],
  ["#6fc3ff", "Голубой"],
  ["#ff8ac2", "Розовый"],
  ["#c44427", "Красный"],
  ["#6242dc", "Фиолетовый"],
];
const TITLES: Record<string, string> = {
  text: "Текст",
  signature: "Подпись",
  image: "Изображение",
  note: "Заметка",
  link: "Ссылка",
  highlight: "Выделение",
  underline: "Подчёркивание",
  strikeOut: "Зачёркивание",
  ink: "Рисунок",
  square: "Фигура",
  circle: "Фигура",
};

let viewer: Viewer | null = null;

const group = (body: string): string => `<div class="group">${body}</div>`;
const line = (title: string, content: string): string => `<div class="row"><label>${esc(title)}</label>${filler}${content}</div>`;

function action(name: string, iconName: string, title: string, className = "", hint = ""): string {
  return `<button type="button" data-action="${esc(name)}" title="${esc(title)}" aria-label="${esc(title)}" class="wideBtn ${className}">${icon(iconName)}<span>${esc(title)}${hint ? `<small>${esc(hint)}</small>` : ""}</span></button>`;
}

function selectField(prop: string, title: string, values: string[], current: string, style = ""): string {
  return `<div class="select"><select aria-label="${esc(title)}" data-prop="${prop}" style="${style}">${values.map((value) => `<option ${value === current ? "selected" : ""}>${esc(value)}</option>`).join("")}</select>${icon("chevron-down", 16)}</div>`;
}

function num(prop: string, title: string, value: number, min: number, max: number, step = 1): string {
  return `<div class="num"><input aria-label="${esc(title)}" type="number" min="${min}" max="${max}" step="${step}" value="${Number.isFinite(value) ? Math.round(value * 100) / 100 : 0}" data-prop="${prop}"></div>`;
}

function swatches(actionName: string, prop: string, label: string, current: string | undefined, colors: [string, string][], none = false): string {
  const value = current ?? INK;
  void label;
  return `<div class="swatches">${none ? `<button type="button" data-action="${actionName}:none" title="Без заливки" aria-label="Без заливки" aria-pressed="${value === "none"}" style="background:repeating-linear-gradient(45deg,#fff 0 3px,#d6d6e0 3px 6px)"></button>` : ""}${colors
    .map(([hex, title]) => `<button type="button" data-action="${actionName}:${hex}" title="${esc(title)}" aria-label="${esc(title)}" style="background:${hex}" aria-pressed="${value.toLowerCase() === hex}"></button>`)
    .join("")}<label title="Другой цвет" style="${none && value === "none" ? "display:none" : ""}"><input type="color" aria-label="Другой цвет" value="${/^#[0-9a-f]{6}$/i.test(value) ? value : "#142947"}" data-prop="${prop}"></label></div>`;
}

function opacityGroup(object: Overlay): string {
  const opacity = object.opacity ?? 100;
  return group(
    `<div class="row"><label>Непрозрачность</label>${filler}<output id="alpha">${opacity}%</output></div>` +
      `<input aria-label="Непрозрачность" type="range" min="0" max="100" value="${opacity}" data-prop="opacity">` +
      line("Поворот, °", num("angle", "Поворот", object.angle ?? 0, -360, 360)),
  );
}

function objectActions(object: Overlay, extra: string): string {
  const label = object.kind === "signature" || object.label === "Подпись" ? "Удалить со страницы" : "Удалить";
  return group(extra + action("duplicate", "copy", "Дублировать") + action("delete", "trash-2", label, "danger"));
}

function paperName(width: number, height: number): string {
  const names: [number, number, string][] = [
    [595, 842, "A4"],
    [420, 595, "A5"],
    [842, 1191, "A3"],
    [612, 792, "Letter"],
  ];
  return names.find(([w, h]) => (Math.abs(width - w) < 6 && Math.abs(height - h) < 6) || (Math.abs(width - h) < 6 && Math.abs(height - w) < 6))?.[2] ?? "";
}

export function renderInspector(state: DocState, instance: Viewer, before: DocState | null): void {
  viewer = instance;
  const box = byId("inspector");
  const object = selectedObject(state);
  const selection = state.selection;
  const objectPageId = selection?.kind === "object" ? selection.pageId : undefined;
  const page = state.snapshot.view.pages[state.page];
  const head = (title: string, extra = "") => `<div class="panelHead">${title}${extra}${filler}${button("props", "x", "Закрыть свойства")}</div>`;
  if (before && before.selection !== state.selection) box.scrollTop = 0;
  if (!object) {
    if (selection?.kind === "image") {
      box.innerHTML =
        head("Изображение") +
        group(`<p class="signHelp">Это изображение входит в содержимое страницы. Его можно заменить другим файлом, не трогая остальное.</p>` + action("replaceImage", "image", "Заменить изображение") + action("savePlacedImage", "download", "Сохранить как файл") + action("clearSelection", "x", "Отменить выбор"));
    } else if (selection?.kind === "pages") {
      box.innerHTML =
        head("Страницы", ` <small>${selection.pageIds.length}</small>`) +
        group(action("rotatePage", "rotate-cw", "Повернуть на 90°") + action("duplicatePages", "copy", "Дублировать") + action("deletePages", "trash-2", "Удалить страницы", "danger") + action("extractPages", "file-down", "Извлечь в новый PDF") + action("clearSelection", "x", "Снять выбор"));
    } else if (page) {
      const size = viewSize(page);
      const format = paperName(page.width, page.height);
      const flags = state.snapshot.flags;
      box.innerHTML =
        head("Страница") +
        group(action("rotatePage", "rotate-cw", "Повернуть страницу") + action("organize", "files", "Порядок страниц")) +
        group(
          `<div class="kv"><span>Размер</span><b>${Math.round(page.width)} × ${Math.round(page.height)} pt${format ? ` · ${format}` : ""}</b></div>` +
            `<div class="kv"><span>Поворот</span><b>${page.rotation}°</b></div>` +
            `<div class="kv"><span>Страница</span><b>${state.page + 1} из ${state.snapshot.view.pages.length}</b></div>` +
            (flags.encrypted ? `<div class="kv"><span>Защита</span><b>${flags.openedWithPassword ? "Открыт с паролем" : "Защищён паролем владельца"}</b></div>` : "") +
            (flags.signed ? `<div class="kv"><span>Подпись</span><b>Криптографическая подпись станет недействительной после сохранения</b></div>` : "") +
            `<div class="kv"><span>На экране</span><b>${Math.round(size.x)} × ${Math.round(size.y)}</b></div>`,
        );
    } else {
      box.innerHTML = head("Страница");
    }
    return;
  }
  let body = "";
  switch (object.kind) {
    case "text": {
      const formats: [string, string][] = [
        ["bold", "Жирный"],
        ["italic", "Курсив"],
        ["underline", "Подчёркнутый"],
        ["strike", "Зачёркнутый"],
      ];
      body =
        group(
          `<span class="label">Шрифт</span>` + selectField("font", "Шрифт", ["Prata", "Manrope"], object.font === "manrope" ? "Manrope" : "Prata", `font-family:${object.font === "manrope" ? "Manrope" : "Prata"}`) +
            `<div class="row">${selectField("weight", "Начертание", ["Обычный", "Жирный"], object.bold ? "Жирный" : "Обычный")}${num("size", "Размер шрифта", object.size ?? 12, 4, 400, 0.5)}</div>` +
            `<div class="row even">${formats.map(([key, text]) => button(`toggle:${key}`, key === "strike" ? "strikethrough" : key, text, `aria-pressed="${!!object[key as keyof Overlay]}"`, object[key as keyof Overlay] ? "active" : "")).join("")}</div>`,
        ) +
        group(
          `<span class="label">Выравнивание</span><div class="row even">${(["left", "center", "right"] as const)
            .map((align, index) => button(`align:${align}`, `align-${align}`, ["По левому краю", "По центру", "По правому краю"][index], `aria-pressed="${(object.align ?? "left") === align}"`, (object.align ?? "left") === align ? "active" : ""))
            .join("")}</div>` + line("Интервал букв", num("tracking", "Межбуквенный интервал", object.tracking ?? 0, -5, 60, 0.5)),
        ) +
        group(line("Цвет текста", `<span style="font-size:12px;color:var(--muted)">${esc((object.color ?? INK).toUpperCase())}</span>`) + swatches("color", "color", "Цвет текста", object.color, COLORS)) +
        opacityGroup(object) +
        objectActions(object, action("rewrite", "pencil-line", "Изменить текст"));
      break;
    }
    case "signature": {
      const pageOf = state.snapshot.view.pages.find((item) => item.id === (selection?.kind === "object" ? selection.pageId : undefined));
      const w = pageOf?.width ?? 595;
      const h = pageOf?.height ?? 842;
      body =
        group(line("Ширина", num("w", "Ширина подписи", object.w, 28, Math.round(w))) + line("Высота", num("h", "Высота подписи", object.h, 16, Math.round(h))) + `<p class="signHelp">Углы сохраняют пропорции. Маркеры на сторонах меняют ширину или высоту.</p>`) +
        group(line("Цвет подписи", `<span style="font-size:12px;color:var(--muted)">${esc((object.color ?? INK).toUpperCase())}</span>`) + swatches("color", "color", "Цвет подписи", object.color, COLORS)) +
        opacityGroup(object) +
        objectActions(object, action("remember", "signature", "Сохранить подпись"));
      break;
    }
    case "image":
      body =
        group(
          line("Ширина", num("w", "Ширина", object.w, 1, 20000)) + line("Высота", num("h", "Высота", object.h, 1, 20000)) +
            action("replaceObjectImage", "image", "Заменить изображение", "", "Выбрать другой файл") +
            action("saveObjectImage", "download", "Сохранить как файл"),
        ) +
        opacityGroup(object) +
        objectActions(object, object.label === "Подпись" ? action("remember", "signature", "Сохранить подпись") : "");
      break;
    case "square":
    case "circle": {
      const stroke = object.stroke ?? "#000000";
      body =
        group(
          swatches("fill", "fill", "Заливка", object.fill ?? "none", COLORS, true) +
            swatches("strokeColor", "stroke", "Контур", stroke === "none" ? undefined : stroke, COLORS) +
            `<div class="row">${line("Толщина контура", num("strokeWidth", "Толщина контура", object.strokeWidth ?? 2, 0, 40, 0.5))}</div>` +
            `<div class="row even">${button("stroke:none", "x", "Без контура", `aria-pressed="${stroke === "none"}"`, stroke === "none" ? "active" : "", "Без контура")}</div>`,
        ) +
        opacityGroup(object) +
        objectActions(object, "");
      break;
    }
    case "highlight":
      body = group(swatches("color", "color", "Цвет выделения", object.color, MARK_COLORS)) + opacityGroup(object) + objectActions(object, "");
      break;
    case "underline":
    case "strikeOut":
      body = group(swatches("color", "color", "Цвет линии", object.color, MARK_COLORS)) + opacityGroup(object) + objectActions(object, "");
      break;
    case "ink":
      body = group(line("Толщина пера", num("width", "Толщина пера", object.width ?? 2, 0.5, 20, 0.5)) + swatches("color", "color", "Цвет рисунка", object.color, COLORS)) + opacityGroup(object) + objectActions(object, "");
      break;
    case "note":
      body = group(`<span class="label">Текст заметки</span><textarea data-prop="text" maxlength="5000" aria-label="Текст заметки">${esc(object.text ?? "")}</textarea>`) + group(swatches("color", "color", "Цвет заметки", object.color, MARK_COLORS)) + objectActions(object, "");
      break;
    case "link":
      body =
        group(
          `<span class="label">Адрес ссылки</span><div class="field"><input data-prop="url" aria-label="Адрес ссылки" placeholder="https://" value="${esc(object.url ?? "")}" maxlength="2000"></div>` +
            `<span class="label">или страница документа</span>` +
            selectField("page", "Страница", ["—", ...state.snapshot.view.pages.map((_, index) => String(index + 1))], object.page ? String(object.page) : "—") +
            `<p class="signHelp">Адрес открывает сайт, страница ведёт внутри документа.</p>`,
        ) +
        objectActions(object, action("openLink", "external-link", "Перейти по ссылке"));
      break;
    default:
      body = objectActions(object, "");
  }
  box.innerHTML = head(TITLES[object.kind] ?? "Объект") + body;
}

/** Applies a property change to the selected object as one command. */
export async function updateSelected(patch: Partial<Overlay>): Promise<boolean> {
  const doc = currentDoc();
  const selection = doc?.selection;
  if (!doc || !selection || selection.kind !== "object") return false;
  const pageId = selection.pageId;
  const object = objectsOf(doc, pageId).find((item) => item.id === selection.objectId);
  if (!object) return false;
  const next: Overlay = { ...object, ...patch };
  if (object.kind === "text") {
    const layout = await runtime()
      .client.layoutText({ text: next.text ?? "", font: next.font, size: next.size ?? 12, bold: next.bold, tracking: next.tracking ?? 0, lineHeight: next.lineHeight }, next.w)
      .catch(() => null);
    if (layout) next.h = Math.max(1, layout.height);
  }
  const result = await applyOp(doc.id, { op: "updateObject", args: { pageId, object: next } });
  return !!result;
}

// ----- events -----------------------------------------------------------------------------

export function bindInspectorEvents(): void {
  const box = byId("inspector");
  const selected = (): { doc: DocState; pageId: number; object: Overlay } | null => {
    const doc = currentDoc();
    const selection = doc?.selection;
    if (!doc || !selection || selection.kind !== "object") return null;
    const object = objectsOf(doc, selection.pageId).find((item) => item.id === selection.objectId);
    return object ? { doc, pageId: selection.pageId, object } : null;
  };
  box.addEventListener("input", (event) => {
    const target = event.target;
    if (!(target instanceof HTMLInputElement) || !target.dataset.prop) return;
    const current = selected();
    if (!current || !viewer) return;
    // While a slider or number field is used the change is only previewed on the page.
    const value = target.type === "range" || target.type === "number" ? Number(target.value) : target.value;
    if (typeof value === "number" && !Number.isFinite(value)) return;
    if (target.dataset.prop === "opacity") byId<HTMLOutputElement>("alpha").value = `${value}%`;
    viewer.setPreview({ pageId: current.pageId, overrides: new Map([[current.object.id, { ...current.object, [target.dataset.prop]: value }]]) });
  });
  box.addEventListener("change", (event) => {
    const target = event.target;
    if (!(target instanceof HTMLInputElement || target instanceof HTMLSelectElement) || !target.dataset.prop) return;
    const current = selected();
    if (!current) return;
    viewer?.setPreview(null);
    const prop = target.dataset.prop;
    let value: unknown = target.value;
    if (target instanceof HTMLSelectElement) {
      if (prop === "font") value = target.value === "Manrope" ? "manrope" : "prata";
      else if (prop === "weight") value = target.value === "Жирный";
      else if (prop === "page") value = target.value === "—" ? null : Number(target.value);
    } else if (target.type === "number" || target.type === "range") {
      value = Math.max(Number(target.min || -1e9), Math.min(Number(target.max || 1e9), Number(target.value)));
    }
    if (prop === "weight") void updateSelected({ bold: value as boolean });
    else if (prop === "page") void updateSelected({ page: value as number | undefined, url: undefined });
    else void updateSelected({ [prop]: value } as Partial<Overlay>);
  });
}

// ----- actions -----------------------------------------------------------------------------

export function registerInspectorActions(): void {
  bindInspectorEvents();
  const selected = (): { doc: DocState; pageId: number; object: Overlay } | null => {
    const doc = currentDoc();
    const selection = doc?.selection;
    if (!doc || !selection || selection.kind !== "object") return null;
    const object = objectsOf(doc, selection.pageId).find((item) => item.id === selection.objectId);
    return object ? { doc, pageId: selection.pageId, object } : null;
  };
  registerAction("toggle", (arg) => {
    const current = selected();
    if (current) void updateSelected({ [arg]: !current.object[arg as keyof Overlay] } as Partial<Overlay>);
  });
  registerAction("align", (arg) => void updateSelected({ align: arg as Overlay["align"] }));
  registerAction("color", (arg) => void updateSelected({ color: arg }));
  registerAction("fill", (arg) => void updateSelected({ fill: arg }));
  registerAction("strokeColor", (arg) => void updateSelected({ stroke: arg }));
  registerAction("stroke", (arg) => void updateSelected({ stroke: "none" }));
  registerAction("clearSelection", () => {
    const doc = currentDoc();
    if (doc) select(doc.id, null);
  });
  registerAction("rewrite", () => {
    const current = selected();
    if (current) openDialog({ name: "text", pageId: current.pageId, objectId: current.object.id });
  });
  registerAction("duplicate", () => {
    const current = selected();
    if (!current) return;
    const page = current.doc.snapshot.view.pages.find((item) => item.id === current.pageId);
    const copy: Overlay = { ...current.object, id: 0, x: Math.max(0, Math.min((page?.width ?? 595) - current.object.w, current.object.x + 12)), y: Math.max(0, Math.min((page?.height ?? 842) - current.object.h, current.object.y + current.object.h + 6)) };
    void applyOp(current.doc.id, { op: "addObjects", args: { pageId: current.pageId, objects: [copy] } }).then((result) => {
      const created = result?.change.created ?? [];
      if (created.length) select(current.doc.id, { kind: "object", pageId: current.pageId, objectId: created[0] });
    });
  });
  registerAction("delete", () => {
    const current = selected();
    if (current) void applyOp(current.doc.id, { op: "removeObjects", args: { pageId: current.pageId, ids: [current.object.id] } });
    document.body.classList.remove("showProps");
  });
  registerAction("remember", () => {
    const current = selected();
    if (current) openDialog({ name: "signature", pageId: current.pageId, save: current.object.id });
  });
  registerAction("rotatePage", () => {
    const doc = currentDoc();
    if (!doc) return;
    const ids = doc.selection?.kind === "pages" ? doc.selection.pageIds : doc.snapshot.view.pages.slice(doc.page, doc.page + 1).map((page) => page.id);
    if (ids.length) void applyOp(doc.id, { op: "rotatePages", args: { pageIds: ids, degrees: 90 } });
  });
  registerAction("organize", () => openDialog({ name: "organize" }));
  registerAction("duplicatePages", () => {
    const doc = currentDoc();
    if (doc?.selection?.kind === "pages") void applyOp(doc.id, { op: "duplicatePages", args: { pageIds: doc.selection.pageIds } });
  });
  registerAction("deletePages", () => {
    const doc = currentDoc();
    if (doc?.selection?.kind !== "pages") return;
    if (doc.snapshot.view.pages.length <= doc.selection.pageIds.length) {
      toast("Нельзя удалить все страницы документа");
      return;
    }
    void applyOp(doc.id, { op: "deletePages", args: { pageIds: doc.selection.pageIds } });
  });
  registerAction("extractPages", () => {
    const doc = currentDoc();
    if (doc?.selection?.kind === "pages") openDialog({ name: "split", pages: doc.selection.pageIds });
  });
  registerAction("openLink", () => {
    const current = selected();
    if (!current) return;
    if (current.object.url && /^(https?:|mailto:)/i.test(current.object.url)) window.open(current.object.url, "_blank", "noopener,noreferrer");
    else if (current.object.page) goPage(current.doc.id, current.object.page - 1, true);
  });
  registerAction("replaceObjectImage", () => {
    const current = selected();
    if (current) openDialog({ name: "replaceImage", pageId: current.pageId, objectId: current.object.id });
  });
  registerAction("saveObjectImage", () => {
    const current = selected();
    if (!current) return;
    const entry = runtime().images.get(current.object.src ?? -1);
    if (!entry) return;
    saveBlob(entry.bytes, entry.name.replace(/\.[a-z]+$/i, "") + (entry.bytes[0] === 0x89 ? ".png" : ".jpg"), entry.bytes[0] === 0x89 ? "image/png" : "image/jpeg");
    toast("Файл сохранён");
  });
  registerAction("replaceImage", () => {
    const doc = currentDoc();
    if (doc?.selection?.kind === "image") openDialog({ name: "replaceImage", pageId: doc.selection.pageId });
  });
  registerAction("savePlacedImage", () => {
    const doc = currentDoc();
    if (!doc || doc.selection?.kind !== "image") return;
    const pageId = doc.selection.pageId;
    const occurrence = doc.selection.occurrence;
    void (async () => {
      const images = await runtime().client.listImages(pageId);
      const info = images.images[occurrence];
      if (!info) return;
      const bytes = await runtime().client.imageBytes(pageId, occurrence);
      saveBlob(bytes, `${info.name}.${info.mime === "image/jpeg" ? "jpg" : "png"}`, info.mime);
    })();
  });
}
