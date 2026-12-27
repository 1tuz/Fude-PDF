// «Все инструменты» and the help dialog. The catalogue lists every tool with the action
// that starts it; the features own those actions, so nothing here knows about PDFs.
import { registerAction, registerDialog } from "../features/registry";
import { currentDoc, toast, store } from "../state/actions";
import { byId, esc, icon } from "../ui/dom";
import { currentDialog, type DialogHandle } from "../ui/dialog";
import { translate, translateStatus } from "../ui/i18n";
import { trigger } from "./shell";

/** Action, Lucide icon, title. */
type Entry = [string, string, string];

const LIBRARY: [string, Entry[]][] = [
  [
    "Правка и проверка",
    [
      ["addText", "type", "Добавить текст"],
      ["addImage", "image", "Добавить изображение"],
      ["search", "search", "Поиск и замена"],
      ["mark", "highlighter", "Пометки"],
      ["bookmarks", "link-2", "Ссылки и закладки"],
      ["compare", "git-compare", "Сравнить PDF"],
    ],
  ],
  [
    "Страницы",
    [
      ["organize", "files", "Порядок страниц"],
      ["rotate", "rotate-cw", "Повернуть страницы"],
      ["merge", "layers", "Объединить PDF"],
      ["split", "scissors", "Разделить PDF"],
      ["pageNumbers", "list-ordered", "Колонтитулы и номера"],
      ["watermark", "stamp", "Водяной знак"],
    ],
  ],
  [
    "Формы и защита",
    [
      ["forms", "text-cursor-input", "Создать или заполнить форму"],
      ["sign", "signature", "Добавить подпись"],
      ["redact", "square-dashed", "Удаление данных"],
      ["security", "lock-keyhole", "Пароль документа"],
      ["flatten", "layers", "Объединить слои"],
    ],
  ],
  [
    "Сканирование",
    [
      ["ocr", "scan-text", "Распознать текст"],
      ["scan", "scan-line", "Сканировать камерой"],
      ["imagesToPdf", "file-input", "Изображения в PDF"],
    ],
  ],
  [
    "Преобразование",
    [
      ["docx", "file-text", "PDF в Word"],
      ["xlsx", "table-2", "PDF в Excel"],
      ["archive", "file-check-2", "Архивный PDF/A-2a"],
      ["extractImages", "image", "Извлечь изображения"],
      ["export", "download", "PDF, JPEG и PNG"],
    ],
  ],
  [
    "Обработка",
    [
      ["flows", "workflow", "Цепочки операций"],
      ["compress", "arrow-down-to-line", "Сжать PDF"],
      ["metadata", "settings-2", "Свойства документа"],
      ["theme", "moon", "Сменить тему"],
      ["help", "circle-help", "О Fude PDF"],
    ],
  ],
];

/** Tools that work without an open document. */
const WITHOUT_DOCUMENT = new Set(["all", "theme", "help", "imagesToPdf", "scan", "merge", "settings", "flows"]);

export function canUseTool(action: string, ready: boolean): boolean {
  return action !== "archive" && (ready || WITHOUT_DOCUMENT.has(action));
}

const SHORTCUTS: [string, string][] = [
  ["Ctrl / ⌘ + Z · Ctrl / ⌘ + Shift + Z", "Отменить · повторить"],
  ["Ctrl / ⌘ + C · Ctrl / ⌘ + V", "Скопировать объект · вставить на страницу"],
  ["Ctrl / ⌘ + F", "Найти и заменить"],
  ["↑ · ↓", "Предыдущая · следующая страница"],
  ["Стрелки (выбран объект)", "Сдвинуть объект; с Shift — крупнее"],
  ["Delete · Backspace", "Удалить выбранный объект"],
  ["Enter · Esc", "Подтвердить в диалоге · закрыть"],
];

function entryButton(entry: Entry, hasDocument: boolean): string {
  const blocked = !canUseTool(entry[0], hasDocument);
  const hint = entry[0] === "archive"
    ? "PDF/A-2a пока недоступен: движок не создаёт обязательную структуру документа."
    : "Сначала откройте PDF";
  return `<button type="button" data-action="tool:${esc(entry[0])}" class="entry"${blocked ? " disabled" : ""} title="${esc(blocked ? translateStatus(hint, store.get().settings.language) : entry[2])}">${icon(entry[1])}<span>${esc(entry[2])}</span></button>`;
}

function catalogDialog(dialog: { filter?: string }, handle: DialogHandle): void {
  handle.root.innerHTML = `<input type="search" id="filter" placeholder="Найти инструмент" aria-label="Найти инструмент" autocomplete="off"><div id="library"></div>`;
  const hasDocument = currentDoc()?.status === "ready";
  const lang = store.get().settings.language;
  const filter = byId<HTMLInputElement>("filter");
  const library = byId("library");
  const show = (): void => {
    const query = filter.value.trim().toLowerCase();
    const shown = LIBRARY.map(([group, entries]) => [group, entries.filter((entry) => `${group} ${entry[2]} ${entry[0]} ${translate(group, lang)} ${translate(entry[2], lang)}`.toLowerCase().includes(query))] as [string, Entry[]]).filter(([, entries]) => entries.length > 0);
    library.innerHTML = shown.length
      ? shown.map(([group, entries]) => `<section><h3>${esc(group)}</h3>${entries.map((entry) => entryButton(entry, hasDocument)).join("")}</section>`).join("")
      : "<p>Ничего не найдено. Попробуйте другое название.</p>";
  };
  filter.addEventListener("input", show);
  filter.addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    library.querySelector<HTMLButtonElement>("button.entry:not(:disabled)")?.click();
  });
  if (dialog.filter) filter.value = dialog.filter;
  show();
  filter.focus();
}

function helpDialog(handle: DialogHandle): void {
  handle.root.innerHTML = `
  <p><b>Fude PDF</b> редактирует PDF прямо в браузере. Движок на Rust и WebAssembly работает на этом устройстве: файлы, пароли и подписи не покидают компьютер, аккаунт не нужен.</p>
  <p>Подпись в Fude PDF — графическая отметка: нарисованный штрих, набранное имя или изображение. Она не удостоверяет личность криптографически. Документ с цифровой подписью теряет её силу после сохранения копии.</p>
  <h3>Клавиатура</h3>
  <table><tbody>${SHORTCUTS.map(([keys, action]) => `<tr><td><kbd>${esc(keys)}</kbd></td><td>${esc(action)}</td></tr>`).join("")}</tbody></table>
  <h3>Что хранится в браузере</h3>
  <p>По умолчанию — только тема оформления. Недавние файлы и копии для восстановления сохраняются, только если вы это включите. Данные можно удалить в настройках.</p>
  <button type="button" class="entry" data-action="tool:settings">${icon("settings-2")}<span>Настройки</span></button>
  <button type="button" class="entry" data-action="tool:all">${icon("layout-grid")}<span>Все инструменты</span></button>`;
}

export function mountCatalog(): void {
  registerDialog("catalog", (dialog, handle) => catalogDialog(dialog as { name: "catalog"; filter?: string }, handle));
  registerDialog("help", (_dialog, handle) => helpDialog(handle));
  registerAction("tool", (arg) => {
    // The tool opens its own window or acts at once; the catalogue steps aside first.
    if (!canUseTool(arg, currentDoc()?.status === "ready")) return;
    currentDialog()?.close();
    if (!trigger(arg)) toast("Инструмент недоступен", 3000);
  });
}
