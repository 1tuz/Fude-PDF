// The frame of the editor around the viewer: header with the document tabs, the rail
// of modes, the floating toolbar, the zoom bar, the pages panel and the inspector.
// Layout and wording follow the approved mockup; state comes from the store.
import { applyMany, applyOp, cancelOperation, closeDocument, currentDoc, goPage, markSaved, openDocument, openDialog, openWithPassword, redo, runtime, select, setMode, setTheme, setTool, setZoom, stepPage, store, toast, undo, updateDoc, updateSettings } from "../state/actions";
import { type AppState, type DocState, type DialogState, activeDoc, formatBytes } from "../state/store";
import type { Overlay } from "../engine/types";
import { byId, button, esc, filler, icon, isPdfFile, readFileBytes, separator } from "../ui/dom";
import { currentDialog, isDialogOpen, openDialog as openDialogElement } from "../ui/dialog";
import { fitZoom, stepZoom } from "../viewer/interactions";
import type { Viewer } from "../viewer/viewer";
import { registerAction, registerDialog, renderDialog, runAction } from "../features/registry";
import type { DialogHandle } from "../ui/dialog";
import { renderPages } from "./pages";
import { canUseTool, mountCatalog } from "./catalog";
import { renderInspector } from "./inspector";

const $ = <T extends HTMLElement = HTMLElement>(id: string): T => byId<T>(id);

const railItems: [string, string, string][] = [
  ["edit", "pencil-line", "Правка"],
  ["mark", "highlighter", "Пометки"],
  ["sign", "signature", "Подпись"],
  ["forms", "text-cursor-input", "Формы"],
  ["ocr", "scan-text", "OCR"],
];

const TITLES: Record<DialogState["name"], string> = {
  export: "Экспорт",
  signature: "Подпись",
  catalog: "Все инструменты",
  organize: "Порядок страниц",
  file: "Документ",
  help: "Fude PDF",
  search: "Поиск и замена",
  text: "Текст",
  note: "Заметка",
  editLine: "Изменить текст",
  link: "Ссылка",
  bookmarks: "Закладки",
  metadata: "Свойства документа",
  pageNumbers: "Колонтитулы и номера",
  watermark: "Водяной знак",
  merge: "Объединить PDF",
  split: "Разделить PDF",
  rotate: "Повернуть страницы",
  flatten: "Объединить слои",
  compress: "Сжать PDF",
  password: "Введите пароль",
  security: "Пароль документа",
  redact: "Удаление данных",
  ocr: "Распознать текст",
  imagesToPdf: "Изображения в PDF",
  extractImages: "Извлечь изображения",
  compare: "Сравнить PDF",
  flows: "Цепочки операций",
  scan: "Сканировать камерой",
  convert: "Преобразование",
  fields: "Поля формы",
  replaceImage: "Заменить изображение",
  shape: "Фигура",
  recent: "Недавние файлы",
  settings: "Настройки",
  print: "Печать",
  pageInfo: "Свойства страницы",
  fieldList: "Поля формы",
};

const narrow = () => innerWidth <= 1010;
const compact = () => innerWidth <= 810;
const phone = () => innerWidth <= 600;

/** Hooks features use to start work from the shell. */
export const shellHooks: { imageDropped?: (file: File) => void; imageChosen?: (file: File) => void } = {};

let viewer: Viewer;

/** The page viewer of the application (thumbnails, marks, page images). */
export function getViewer(): Viewer {
  return viewer;
}

export function mountShell(instance: Viewer): void {
  viewer = instance;
  document.querySelectorAll("[data-icon]").forEach((node) => {
    node.innerHTML = icon((node as HTMLElement).dataset.icon!);
  });
  viewer.onZoom = () => {
    const doc = currentDoc();
    const percent = byId<HTMLButtonElement>("percent");
    if (doc && percent) percent.textContent = `${Math.round(viewer.zoom * 100)}%`;
  };
  store.subscribe((state, previous) => render(state, previous));
  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    const element = target?.closest<HTMLElement>("[data-action]");
    if (!element || (element as HTMLButtonElement).disabled) return;
    run(element.dataset.action!, event, element);
  });
  byId("modal").addEventListener("click", (event) => {
    const modal = byId("modal");
    const rect = modal.getBoundingClientRect();
    if (event.target === modal && (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom)) currentDialog()?.close();
  });
  byId("modal").addEventListener("cancel", (event) => {
    event.preventDefault();
    currentDialog()?.close();
  });
  window.addEventListener("resize", () => {
    if (isDialogOpen()) return;
    document.body.classList.remove("showPages", "showProps");
    store.set((state) => ({ ...state }));
  });
  const jump = (event: Event) => {
    const input = event.target;
    const doc = currentDoc();
    if (!doc || !(input instanceof HTMLInputElement) || input.id !== "pageNo") return;
    if (event instanceof KeyboardEvent && event.key !== "Enter") return;
    const page = Number(input.value);
    if (Number.isInteger(page) && page >= 1 && page <= doc.snapshot.view.pages.length) goPage(doc.id, page - 1);
    else input.value = String(doc.page + 1);
  };
  byId("zoom").addEventListener("change", jump);
  byId("zoom").addEventListener("keydown", jump);
  bindFileInputs();
  bindDragAndDrop();
  bindExitWarning();
  baseActions();
  mountCatalog();
  // The prompt for a protected file belongs to the opening of files, which lives here.
  registerDialog("password", (dialog, handle) => passwordDialog(dialog as Extract<DialogState, { name: "password" }>, handle));
  render(store.get(), store.get());
}

function passwordDialog(dialog: Extract<DialogState, { name: "password" }>, handle: DialogHandle): void {
  const doc = store.get().docs.find((item) => item.id === dialog.docId);
  if (!doc || doc.status === "error") return handle.close();
  handle.root.innerHTML = `<p>Файл защищён паролем. Пароль нужен, чтобы открыть его: он остаётся в памяти и не записывается на диск.</p><label>Пароль<input id="pwd" type="password" autocomplete="off" spellcheck="false"></label><div class="row end">${button("close", null, "Отмена", "", "", "Отмена")}<button type="button" class="primary" data-action="pwdOpen">Открыть</button></div>`;
  const input = byId<HTMLInputElement>("pwd");
  input.focus();
  registerAction("pwdOpen", () => void openWithPassword(doc.id, input.value).then((ok) => (ok ? handle.close() : input.select())));
}

// ----- rendering ------------------------------------------------------------------------

let lastKey = "";

function selectionKey(doc: DocState): string {
  const selection = doc.selection;
  if (!selection) return "";
  if (selection.kind === "object") return `o${selection.pageId}:${selection.objectId}`;
  if (selection.kind === "text") return `t${selection.pageId}:${selection.glyphs.length}`;
  if (selection.kind === "pages") return `p${selection.pageIds.join(",")}`;
  return `i${selection.pageId}:${selection.xobject}:${selection.occurrence}`;
}

function render(state: AppState, previous: AppState): void {
  const doc = activeDoc(state);
  if (state.toast !== previous.toast) {
    const notice = byId("toast");
    notice.textContent = state.toast ?? "";
    (currentDialog()?.modal ?? document.body).append(notice);
  }
  const before = previous.active === state.active ? activeDoc(previous) : null;
  document.body.classList.toggle("dark", state.theme === "dark");
  document.documentElement.style.colorScheme = state.theme;
  const any = !!doc && doc.status !== "error";
  document.querySelector<HTMLButtonElement>('[data-action="export"]')!.disabled = doc?.status !== "ready";
  document.body.classList.toggle("noPages", !any || !doc!.showPages);
  document.body.classList.toggle("noProps", !any || !doc!.showProps);
  byId("view").hidden = !any;
  if (!any) {
    byId("welcome").hidden = false;
    byId("toolbar").style.display = "none";
    byId("zoom").style.display = "none";
    byId("pages").style.visibility = "hidden";
    byId("rail").innerHTML = rail(state, null);
    byId("history").innerHTML = "";
    byId("tabs").innerHTML = fileButton(null, state);
    byId("inspector").innerHTML = "";
    const welcomeKey = "welcome:" + state.settings.language;
    if (lastKey !== welcomeKey) {
      lastKey = welcomeKey;
      renderWelcome(state);
    }
    renderBusy(null);
    renderOpenDialog(state, null);
    return;
  }
  byId("welcome").hidden = true;
  byId("toolbar").style.display = "";
  byId("zoom").style.display = "";
  byId("pages").style.visibility = "";
  const current = doc!;
    const key = [
      current.id,
      current.snapshot.view.revision,
      current.page,
      selectionKey(current),
      current.mode,
      current.tool,
      current.showPages,
      current.showProps,
      current.fieldType,
      current.ocrVisible,
      current.showMarkup,
      current.status,
      current.name,
      state.docs.length,
      state.theme,
      current.snapshot.view.canUndo,
      current.snapshot.view.canRedo,
      current.savedRevision,
      current.base?.version,
    ].join("|");
  if (key !== lastKey) {
    byId("tabs").innerHTML = fileButton(current, state);
    byId("history").innerHTML = history(current);
    lastKey = key;
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const focus = active && !isDialogOpen() ? [active.dataset.action ?? "", active.dataset.prop ?? "", active.id] : null;
    byId("rail").innerHTML = rail(state, current);
    byId("toolbar").innerHTML = toolbar(current);
    byId("zoom").innerHTML = zoomBar(current);
    byId("count").textContent = String(current.snapshot.view.pages.length);
    renderPages(current, viewer, before);
    renderInspector(current, viewer, before);
    if (focus) {
      const next = focus[0]
        ? document.querySelector<HTMLElement>(`[data-action="${CSS.escape(focus[0])}"]`)
        : focus[1]
          ? document.querySelector<HTMLElement>(`[data-prop="${CSS.escape(focus[1])}"]`)
          : focus[2]
            ? document.getElementById(focus[2])
            : null;
      if (next && !active!.isConnected) next.focus({ preventScroll: true });
    }
  }
  renderBusy(current);
  renderOpenDialog(state, current);
}

function fileButton(doc: DocState | null, state: AppState): string {
  if (!doc) {
    return `<button type="button" id="file" data-action="open" aria-label="Открыть PDF"><span id="fname">Открыть PDF</span><i>${icon("chevron-down", 16)}</i></button>`;
  }
  if (state.docs.length === 1) {
    return `<button type="button" id="file" data-action="file" aria-label="Документ" aria-haspopup="dialog"><span id="fname">${esc(doc.name)}</span><i>${icon("chevron-down", 16)}</i></button>`;
  }
  const tabs = state.docs
    .map((item) => {
      const dirty = item.savedRevision !== item.snapshot.view.revision;
      return `<button type="button" role="tab" class="tab${item.id === state.active ? " active" : ""}${dirty ? " dirty" : ""}" data-action="tab:${item.id}" aria-selected="${item.id === state.active}" title="${esc(item.name)}${dirty ? " — есть изменения" : ""}"><span>${esc(item.name)}</span><i data-action="closeTab:${item.id}" role="button" aria-label="Закрыть ${esc(item.name)}" title="Закрыть">${icon("x", 15)}</i></button>`;
    })
    .join("");
  return `${button("file", "chevron-down", "Документ")}${tabs}${button("open", "plus", "Открыть ещё один PDF", 'class="add"', "add")}`;
}

function history(doc: DocState): string {
  return button("undo", "undo-2", "Отменить", doc.snapshot.view.canUndo ? "" : "disabled") + button("redo", "redo-2", "Повторить", doc.snapshot.view.canRedo ? "" : "disabled") + button("search", "search", "Найти и заменить");
}

function rail(state: AppState, doc: DocState | null): string {
  const dark = state.theme === "dark";
  const mode = doc?.status === "ready" ? doc.mode : null;
  const extra: [string, string, string][] = [["all", "layout-grid", "Все инструменты"], ["theme", dark ? "sun" : "moon", "Сменить тему"], ["help", "circle-help", "Справка"]];
  return railItems
    .concat(extra)
    .map(([action, name, title], index): string => {
      const lead = index === 5 ? "<hr>" : index === 6 ? filler : "";
      const secondary = index > 5;
      const active = !secondary && mode === action;
      const disabled = !canUseTool(action, doc?.status === "ready");
      const label = index === 5 ? (phone() ? "Ещё" : "Все<br>инструменты") : esc(title);
      return `${lead}<button type="button" ${disabled ? "disabled" : ""} data-action="${action}" class="${secondary ? "secondary" : active ? "active" : ""}" title="${esc(title)}" aria-label="${esc(title)}" ${index < 2 ? `aria-pressed="${active}"` : ""}><i>${icon(name, secondary ? 21 : 23)}</i>${label}</button>`;
    })
    .join("");
}

function toolButton(doc: DocState, action: string, name: string, title: string, label = "", extra = ""): string {
  const active = doc.tool === action;
  return `<button type="button" data-action="${action}" title="${esc(title)}" aria-label="${esc(title)}" aria-pressed="${active}" class="${active ? "active" : ""}" ${extra}>${icon(name)}${label ? `<span class="word">${label}</span>` : ""}</button>`;
}

function toolbar(doc: DocState): string {
  const lead = narrow() || !doc.showPages ? button("pages", "panel-left-open", "Страницы") + separator : "";
  const base = toolButton(doc, "pointer", "mouse-pointer-2", "Выбор") + toolButton(doc, "hand", "hand", "Перемещение") + separator;
  let tools: string;
  switch (doc.mode) {
    case "mark":
      tools =
        toolButton(doc, "highlight", "highlighter", "Маркер", "Маркер") +
        toolButton(doc, "underline", "underline", "Подчёркивание", "Подчёркивание") +
        toolButton(doc, "strikeOut", "strikethrough", "Зачёркивание", "Зачёркивание") +
        toolButton(doc, "note", "message-square", "Заметка", "Заметка") +
        toolButton(doc, "ink", "pen-line", "Рисунок от руки", "Рисунок");
      break;
    case "sign":
      tools = `<button type="button" data-action="sign" title="Вставить подпись" aria-label="Вставить подпись">${icon("signature")}<span class="word">Подпись</span></button>`;
      break;
    case "forms": {
      const field = (type: string, name: string, text: string) => `<button type="button" data-action="field:${type}" title="${esc(text)}" aria-label="${esc(text)}" aria-pressed="${doc.tool === "shape" && doc.fieldType === type}" class="${doc.tool === "shape" && doc.fieldType === type ? "active" : ""}">${icon(name)}<span class="word">${text}</span></button>`;
      tools = toolButton(doc, "pointer", "text-cursor-input", "Заполнить поля") + field("text", "square", "Текст") + field("checkbox", "check", "Флажок") + field("radio", "circle", "Переключатель") + field("combobox", "chevrons-up-down", "Список") + button("fields", "wrench", "Найти поля автоматически");
      break;
    }
    case "ocr":
      tools = `<button type="button" data-action="ocr" title="Распознать текст" aria-label="Распознать текст">${icon("scan-text")}<span class="word">Распознать</span></button><button type="button" data-action="ocrShow" title="Показать распознанный текст" aria-label="Показать распознанный текст" aria-pressed="${doc.ocrVisible}" class="${doc.ocrVisible ? "active" : ""}">${icon("eye")}</button>`;
      break;
    default:
      tools =
        toolButton(doc, "text", "type", "Текст", "Текст") +
        toolButton(doc, "image", "image", "Изображение", "Изображение") +
        `<button type="button" data-action="shape" title="Фигура" aria-label="Фигура" aria-haspopup="dialog" class="${doc.tool === "shape" || doc.tool === "ink" ? "active" : ""}">${icon("shapes")}<span class="word">Фигура</span>${icon("chevron-down", 14)}</button>`;
  }
  const tail = (phone() ? "" : separator + toolButton(doc, "link", "link-2", "Ссылка")) + (compact() || !doc.showProps ? separator + button("props", "sliders-horizontal", "Свойства") : "");
  return lead + base + tools + tail;
}

function zoomBar(doc: DocState): string {
  const pages = doc.snapshot.view.pages.length;
  const percent = `${Math.round(viewer.zoom * 100)}%`;
  return (
    button("prev", "chevron-left", "Предыдущая страница", doc.page === 0 ? "disabled" : "") +
    `<input aria-label="Номер страницы" id="pageNo" inputmode="numeric" value="${doc.page + 1}"><span> / ${pages}</span>` +
    button("next", "chevron-right", "Следующая страница", doc.page >= pages - 1 ? "disabled" : "") +
    separator +
    button("minus", "minus", "Уменьшить") +
    `<button type="button" id="percent" data-action="${doc.zoomMode === "fit" ? "unfit" : "fit"}" title="По размеру окна" aria-label="Масштаб ${percent}, по размеру окна">${percent}</button>` +
    button("plus", "plus", "Увеличить") +
    separator +
    button("fit", "maximize", "По размеру окна")
  );
}

function renderWelcome(state: AppState): void {
  const downloads = location.hostname === "1tuz.github.io" ? `
    <div class="downloads"><strong>Скачать</strong>
      <a href="./downloads/FudePDF-Windows-x64.msi" download>Windows x64</a>
      <a href="./downloads/FudePDF-macOS-arm64.dmg" download>macOS Apple Silicon</a>
      <a href="./downloads/FudePDF-Linux-amd64.deb" download>Linux .deb</a>
      <a href="./downloads/SHA256SUMS" download>SHA-256</a>
    </div>` : "";
  const recent = state.settings.recent ? state.recent.slice(0, 5) : [];
  byId("welcome").innerHTML = `
  <div class="languages" role="group" aria-label="Язык интерфейса">
    ${([["ru","Русский"],["en","English"],["ja","日本語"]] as const).map(([code, label]) => `<button type="button" lang="${code}" data-action="language:${code}" aria-pressed="${state.settings.language===code}">${label}</button>`).join("")}
  </div>
  <h1>PDF, который остаётся у вас</h1>
  <p>Fude PDF редактирует документы прямо в браузере: Rust и WebAssembly делают всю работу на этом устройстве, файлы не отправляются в сеть.</p>
  <div class="drop" id="dropZone">
    ${button("open", "file-plus-2", "Открыть PDF", "", "primary", "Открыть PDF")}
    <span>или перетащите файл сюда</span>
    ${button("sample", "book-open", "Открыть образец", "", "", "Открыть образец «Путеводитель по Японии»")}
  </div>
  <div class="facts">
    <span>${icon("shield-check", 18)}Без учётной записи</span>
    <span>${icon("cloud-off", 18)}Работает без сети</span>
    <span>${icon("workflow", 18)}Без водяных знаков</span>
  </div>
  <div class="privacy" aria-label="Что запоминать в этом браузере">
    <label class="check small"><input type="checkbox" data-action="privacy:recent" ${state.settings.recent ? "checked" : ""}>Запоминать недавние файлы</label>
    <label class="check small"><input type="checkbox" data-action="privacy:recovery" ${state.settings.recovery ? "checked" : ""}>Хранить копии для восстановления</label>
  </div>
  ${downloads}
  ${recent.length ? `<div class="recent"><h3>Недавние файлы</h3>${recent.map((item, index) => `<button type="button" data-action="recent:${index}" title="Открыть ${esc(item.name)}">${icon("file-text")}<span class="grow">${esc(item.name)}</span><small>${formatBytes(item.size)}</small></button>`).join("")}</div>` : ""}`;
  const zone = byId("dropZone");
  zone.addEventListener("dragover", (event) => {
    event.preventDefault();
    zone.classList.add("over");
  });
  zone.addEventListener("dragleave", () => zone.classList.remove("over"));
  zone.addEventListener("drop", (event) => {
    event.preventDefault();
    zone.classList.remove("over");
    const file = event.dataTransfer?.files?.[0];
    if (file) void openFile(file);
  });
}

function renderBusy(doc: DocState | null): void {
  const busy = byId("busy");
  const label = doc?.status === "opening" ? "Открытие документа…" : doc?.busy;
  busy.hidden = !label;
  if (label) busy.querySelector("span")!.textContent = label;
}

function renderOpenDialog(state: AppState, doc: DocState | null): void {
  const wanted = state.dialog;
  const open = currentDialog();
  if (!wanted) {
    if (open) open.close();
    return;
  }
  if (!doc) {
    // Only windows that do not need a document open on the start screen.
    if (!WITHOUT_DOCUMENT.has(wanted.name)) {
      if (open) open.close();
      return;
    }
  }
  if (open && open.key === dialogKey(wanted)) return;
  open?.close(true);
  const handle = openDialogElement({ title: TITLES[wanted.name] ?? "", wide: wanted.name === "catalog", className: wanted.name === "signature" ? "signatureDialog" : undefined, onClose: () => {
    if (wanted.name === "password" && store.get().docs.some(d => d.id === wanted.docId && d.status === "password")) void closeDocument(wanted.docId);
  } });
  handle.key = dialogKey(wanted);
  if (!renderDialog(wanted, handle, doc ?? placeholder)) handle.close();
  else if (!handle.root.contains(document.activeElement)) {
    handle.root.querySelector<HTMLElement>("input:not([type=hidden]):not(:disabled), textarea, select, button:not(:disabled)")?.focus({ preventScroll: true });
  }
}

const WITHOUT_DOCUMENT = new Set<DialogState["name"]>(["catalog", "help", "settings", "imagesToPdf", "scan", "merge", "recent", "flows"]);

/** A stand-in for the windows that open before any document: they never read its pages. */
const placeholder: DocState = {
  id: 0,
  name: "",
  status: "opening",
  error: null,
  snapshot: { view: { revision: 0, canUndo: false, canRedo: false, pages: [], objects: {}, fields: [], ocr: {}, metadata: {}, bookmarks: [] }, flags: { encrypted: false, openedWithPassword: false, printAllowed: true, copyAllowed: true, modifyAllowed: true, annotateAllowed: true, signed: false, xfa: false, hasForms: false, formFields: 0, pages: 0, pdfVersion: "" }, outline: [], ocrPages: [], warnings: [], base: { version: 0, dirty: true }, render: [] },
  layouts: {},
  base: null,
  file: null,
  savedRevision: 0,
  page: 0,
  selection: null,
  mode: "edit",
  tool: "pointer",
  zoomMode: "fit",
  zoom: 1,
  scroll: 0,
  showPages: true,
  showProps: true,
  shapeKind: "square",
  fieldType: null,
  ocrVisible: false,
  showMarkup: true,
  busy: null,
  warnings: [],
  dirtyName: false,
};

function dialogKey(dialog: DialogState): string {
  return JSON.stringify(dialog);
}

// ----- files ----------------------------------------------------------------------------

export async function openFile(file: File, options: { activate?: boolean } = {}): Promise<void> {
  if (!isPdfFile(file)) {
    if (/^image\//.test(file.type)) {
      if (shellHooks.imageDropped) shellHooks.imageDropped(file);
      else openDialog({ name: "imagesToPdf", files: [{ name: file.name, size: file.size, handle: null, file }] });
      return;
    }
    toast("Fude PDF открывает файлы PDF, а также PNG, JPEG и WebP для вставки");
    return;
  }
  if (file.size > 300 * 1024 * 1024) {
    toast("Файл больше 300 МБ");
    return;
  }
  try {
    const bytes = await readFileBytes(file);
    const opened = await openDocument({ bytes, name: file.name, handle: "handle" in file && file.handle instanceof FileSystemFileHandle ? file.handle : null }, { activate: options.activate });
    const doc = store.get().docs.find((item) => item.id === opened);
    if (doc?.status === "password") openDialog({ name: "password", docId: doc.id });
  } catch (error) {
    toast(error instanceof Error && "code" in error ? (error as { message: string }).message : "Не удалось открыть файл", 7000);
  }
}

/** Selects the title of the sample, the state the approved mockup shows. */
function selectSampleTitle(doc: DocState): void {
  if (!doc.name.startsWith("Путеводитель по Японии")) return;
  const object = doc.snapshot.view.objects["1"]?.[0];
  if (object) select(doc.id, { kind: "object", pageId: 1, objectId: object.id });
}

function pickFile(): void {
  const input = byId<HTMLInputElement>("openFile");
  try {
    if (typeof input.showPicker === "function") input.showPicker();
    else input.click();
  } catch {
    input.click();
  }
}

/** Adds an image file to the current document, centred on the current page. */
export async function addImageFile(file: File, pageId?: number, at?: { x: number; y: number }): Promise<void> {
  const doc = currentDoc();
  if (!doc) {
    openDialog({ name: "imagesToPdf" });
    return;
  }
  if (!["image/png", "image/jpeg", "image/webp"].includes(file.type) || file.size > 25e6) {
    toast("Выберите PNG, JPEG или WebP до 25 МБ");
    return;
  }
  const { addImage } = await import("../state/actions");
  const src = await addImage(doc.id, await readFileBytes(file), file.name);
  if (src === null) return;
  const entry = runtime().images.get(src);
  const page = doc.snapshot.view.pages.find((item) => item.id === pageId) ?? doc.snapshot.view.pages[doc.page];
  if (!entry || !page) return;
  const factor = Math.min(1, (page.width * 0.45) / Math.max(1, entry.width), (page.height * 0.5) / Math.max(1, entry.height));
  const w = Math.max(8, entry.width * factor);
  const h = Math.max(8, entry.height * factor);
  const x = at ? Math.max(0, Math.min(page.width - w, at.x - w / 2)) : (page.width - w) / 2;
  const y = at ? Math.max(0, Math.min(page.height - h, at.y - h / 2)) : (page.height - h) / 2;
  updateDoc(doc.id, (item) => ({ ...item, tool: "pointer" }));
  const result = await applyOp(doc.id, { op: "addObjects", args: { pageId: page.id, objects: [{ id: 0, kind: "image", src, x, y, w, h, opacity: 100, angle: 0 }] } });
  const created = result?.change.created ?? [];
  if (created.length) select(doc.id, { kind: "object", pageId: page.id, objectId: created[0] });
  viewer.request();
}

function bindFileInputs(): void {
  byId("openFile").addEventListener("change", (event) => {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = "";
    if (file) void openFile(file);
  });
  byId("openMany").addEventListener("change", (event) => {
    const input = event.target as HTMLInputElement;
    const files = Array.from(input.files ?? []);
    input.value = "";
    if (files.length === 1) void openFile(files[0]);
    else openDialog({ name: "merge", files: files.map((file) => ({ name: file.name, size: file.size, handle: null, file })) });
  });
  byId("photo").addEventListener("change", (event) => {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = "";
    if (file) {
      if (shellHooks.imageChosen) shellHooks.imageChosen(file);
      else void addImageFile(file);
    }
  });
}

function bindDragAndDrop(): void {
  let depth = 0;
  window.addEventListener("dragenter", (event) => {
    if (!event.dataTransfer?.types.includes("Files")) return;
    depth++;
    document.body.classList.add("dragging");
  });
  window.addEventListener("dragleave", () => {
    depth = Math.max(0, depth - 1);
    if (!depth) document.body.classList.remove("dragging");
  });
  window.addEventListener("dragover", (event) => {
    if (event.dataTransfer?.types.includes("Files")) event.preventDefault();
  });
  window.addEventListener("drop", (event) => {
    if (!event.dataTransfer?.files.length) return;
    event.preventDefault();
    depth = 0;
    document.body.classList.remove("dragging");
    const files = Array.from(event.dataTransfer.files);
    const pdfs = files.filter(isPdfFile);
    if (pdfs.length > 1) {
      openDialog({ name: "merge", files: pdfs.map((file) => ({ name: file.name, size: file.size, handle: null, file })) });
      return;
    }
    files.forEach((file, index) => void openFile(file, { activate: index === 0 }));
  });
}

function bindExitWarning(): void {
  window.addEventListener("beforeunload", (event) => {
    const unsaved = store.get().docs.some((doc) => doc.status === "ready" && doc.savedRevision !== doc.snapshot.view.revision);
    if (!unsaved) return;
    event.preventDefault();
    event.returnValue = "";
  });
}

// ----- base actions -----------------------------------------------------------------------

function run(action: string, event: Event, element: HTMLElement): boolean {
  const name = action.split(":")[0];
  if (railItems.some(([key]) => key === name) && !canUseTool(name, currentDoc()?.status === "ready")) return false;
  const handler = actions.get(name);
  if (handler) {
    handler(action.slice(name.length + 1), event, element);
    return true;
  }
  const handled = runAction(action, event, element);
  if (!handled) console.warn("[fude] no handler for action", action);
  return handled;
}

/** Runs an action of the shell or of a feature from code; `false` when nobody owns it. */
export function trigger(action: string): boolean {
  return run(action, new Event("click"), document.body);
}

const actions = new Map<string, (arg: string, event: Event, element: HTMLElement) => void>();

function on(name: string, handler: (arg: string, event: Event, element: HTMLElement) => void): void {
  actions.set(name, handler);
}

function baseActions(): void {
  on("close", () => currentDialog()?.close());
  on("dismiss", () => document.body.classList.remove("showPages", "showProps"));
  on("open", () => pickFile());
  on("openMany", () => byId<HTMLInputElement>("openMany").click());
  on("photo", () => byId<HTMLInputElement>("photo").click());
  on("sample", () => void openSample());
  on("recent", (arg) => void openRecent(Number(arg)));
  on("tab", (arg) => {
    const id = Number(arg);
    store.set((state) => ({ ...state, active: id, dialog: null }));
  });
  on("closeTab", (arg, event) => {
    event.stopPropagation();
    const doc = store.get().docs.find(item => item.id === Number(arg));
    if (doc && doc.savedRevision !== doc.snapshot.view.revision && !confirm("Закрыть документ без сохранения правок?")) return;
    void closeDocument(Number(arg));
  });
  on("pages", () => {
    const doc = currentDoc();
    if (!doc) return;
    if (narrow()) document.body.classList.toggle("showPages");
    else updateDoc(doc.id, (item) => ({ ...item, showPages: !item.showPages }));
  });
  on("props", () => {
    const doc = currentDoc();
    if (!doc) return;
    if (compact()) document.body.classList.toggle("showProps");
    else updateDoc(doc.id, (item) => ({ ...item, showProps: !item.showProps }));
  });
  on("page", (arg) => {
    currentDialog()?.close();
    document.body.classList.remove("showPages");
    const doc = currentDoc();
    if (doc) goPage(doc.id, Number(arg));
  });
  on("prev", () => step(-1));
  on("next", () => step(1));
  on("undo", () => void undo(require().id));
  on("redo", () => void redo(require().id));
  on("plus", () => stepZoom(1.2));
  on("minus", () => stepZoom(1 / 1.2));
  on("fit", () => {
    const doc = require();
    fitZoom("fit");
    setZoom(doc.id, "fit");
  });
  on("unfit", () => stepZoom(1));
  on("pointer", () => setTool(require().id, "pointer"));
  on("hand", () => setTool(require().id, "hand"));
  on("image", () => setTool(require().id, "image"));
  on("link", () => setTool(require().id, "link"));
  on("highlight", () => setTool(require().id, "highlight"));
  on("underline", () => setTool(require().id, "underline"));
  on("strikeOut", () => setTool(require().id, "strikeOut"));
  on("note", () => setTool(require().id, "note"));
  on("shape", () => {
    const doc = require();
    openDialog({ name: "shape", pageId: doc.snapshot.view.pages[doc.page]?.id ?? 0, x: 0, y: 0 });
  });
  on("field", (arg) => {
    const doc = require();
    updateDoc(doc.id, (item) => ({ ...item, fieldType: arg, tool: "shape" }));
  });
  on("theme", () => setTheme(store.get().theme === "dark" ? "light" : "dark"));
  on("language", language => {
    if (language !== "ru" && language !== "en" && language !== "ja") return;
    if (!updateSettings({ language })) toast("Не удалось сохранить язык в браузере", 6000);
    document.querySelectorAll(".languages button").forEach(button => button.setAttribute("aria-pressed", String(button.getAttribute("lang") === language)));
  });
  on("privacy", (arg, _event, element) => {
    const key = arg === "recent" ? "recent" : "recovery";
    const value = (element as HTMLInputElement).checked;
    lastKey = "";
    if (!updateSettings({ [key]: value })) toast("Браузер не разрешил хранилище: выбор действует до закрытия вкладки", 6000);
    if (key === "recovery" && !value) void import("../state/recovery").then((module) => module.clearRecovery());
  });
  on("file", () => openDialog({ name: "file" }));
  on("help", () => openDialog({ name: "help" }));
  on("all", () => openDialog({ name: "catalog" }));
  on("edit", () => setMode(require().id, "edit"));
  on("mark", () => setMode(require().id, "mark"));
  on("sign", () => {
    const doc = require();
    if (doc.mode !== "sign") setMode(doc.id, "sign");
    openDialog({ name: "signature", pageId: doc.snapshot.view.pages[doc.page]?.id ?? 0 });
  });
  on("forms", () => setMode(require().id, "forms"));
  on("ink", () => setTool(require().id, "ink"));
  on("cancel", () => void cancelOperation(require().id));
}

function require(): DocState {
  const doc = currentDoc();
  if (!doc) throw new Error("Документ не открыт");
  return doc;
}

function step(delta: number): void {
  const doc = currentDoc();
  if (doc) stepPage(doc.id, delta);
}

/** The sample is a real PDF built by the engine; its page titles are text objects added on opening. */
async function openSample(): Promise<void> {
  try {
    const [response, spec] = await Promise.all([fetch(new URL("./sample/guide-japan.pdf", document.baseURI).href), fetch(new URL("./sample/guide-japan.json", document.baseURI).href).then((item) => item.json() as Promise<{ name: string; objects: Record<string, Overlay[]> }>)]);
    if (!response.ok) throw new Error("Образец недоступен");
    const bytes = new Uint8Array(await response.arrayBuffer());
    const id = await openDocument({ bytes, name: spec.name });
    const operations = Object.entries(spec.objects).map(([pageId, objects]) => ({ op: "addObjects" as const, args: { pageId: Number(pageId), objects } }));
    await applyMany(id, operations);
    markSaved(id);
    const doc = store.get().docs.find((item) => item.id === id);
    if (doc) selectSampleTitle(doc);
  } catch (error) {
    toast(error instanceof Error ? error.message : "Не удалось открыть образец", 6000);
  }
}

/** Opens a file of the list of recent files, asking the browser for permission again. */
export async function openRecent(index: number): Promise<void> {
  const item = store.get().recent[index];
  if (!item) return;
  const { recentHandle } = await import("../state/actions");
  const handle = item.handle ?? (await recentHandle(item));
  if (handle) {
    try {
      const file = await (handle as FileSystemFileHandle & { queryPermission?: (d: object) => Promise<string> }).queryPermission?.({ mode: "read" });
      if (file === "granted" || !(handle as { queryPermission?: unknown }).queryPermission) {
        void openFile(await handle.getFile());
        return;
      }
      const granted = await (handle as FileSystemFileHandle & { requestPermission?: (d: object) => Promise<string> }).requestPermission?.({ mode: "read" });
      if (granted === "granted") {
        void openFile(await handle.getFile());
        return;
      }
    } catch {
      // the message below explains what to do
    }
  }
  toast("Браузер не дал доступ к файлу. Откройте его заново кнопкой «Открыть PDF»", 6000);
}
