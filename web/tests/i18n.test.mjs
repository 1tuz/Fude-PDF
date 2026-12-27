import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import * as nodeModule from "node:module";

let instance = 0;
async function load(path) {
  const source = await readFile(new URL(path, import.meta.url), "utf8");
  const code = nodeModule.stripTypeScriptTypes(source, { mode: "strip" });
  return import(`data:text/javascript,${encodeURIComponent(code)}#${instance++}`);
}

test("dynamic status translations are scoped and preserve unknown text", { skip: !nodeModule.stripTypeScriptTypes }, async () => {
  const { translate, translateStatus, translatePrompt } = await load("../src/ui/i18n.ts");
  assert.equal(translate("  Подпись  ", "en"), "  Signature  ");
  assert.equal(translate("Подпись", "ja"), "署名");
  assert.equal(translate("Скачать", "ja"), "ダウンロード");
  assert.equal(translate("Вставить подпись 3", "ja"), "署名3を挿入");
  assert.equal(translateStatus("Результат 2 из 5 · OCR, только поиск", "ja"), "結果 2 / 5 · OCR、検索のみ");
  assert.equal(translateStatus("Неверный пароль", "ja"), "パスワードが違います");
  assert.equal(translate("Текст документа", "en"), "Текст документа");
  assert.equal(translate("Вставить подпись 3", "en"), "Insert signature 3");
  assert.equal(translateStatus("Результат 2 из 5 · OCR, только поиск", "en"), "Result 2 of 5 · OCR, search only");
  assert.equal(translateStatus("Найдено строк: 12", "en"), "Matching lines: 12");
  assert.equal(translateStatus("Визуально проверено страниц: 2 из 5…", "en"), "Pages visually checked: 2 of 5…");
  assert.equal(translateStatus("Выполнено шагов: 4", "en"), "Steps completed: 4");
  assert.equal(translateStatus("Распознавание 2 / 4…", "en"), "Recognizing 2 / 4…");
  assert.equal(translateStatus("Извлечено изображений: 3; пропущено: 1", "en"), "Images extracted: 3; skipped: 1");
  assert.equal(translateStatus("Результат 2 из 5 — личный текст", "en"), "Результат 2 из 5 — личный текст");
  assert.equal(translateStatus("Неверный пароль", "ru"), "Неверный пароль");
  assert.equal(translateStatus("Страница 2: 63% — проверьте", "ja"), "2ページ：63% — 確認してください");
  assert.equal(translateStatus("Страница 2: 63% — личные данные", "ja"), "Страница 2: 63% — личные данные");
  assert.equal(translateStatus("До сжатия 100 КБ, копия 75 КБ. Экономия 25%", "ja"), "圧縮前 100 KB、コピー 75 KB。削減率 25%");
  assert.equal(translateStatus("Найдено изменений: 4. Страниц: 2 и 3.", "ja"), "検出した変更：4件。ページ数：2と3。");
  const compareNotice = "Визуально проверено 2 из 4 пар страниц: страница недоступна. Проверка использует уменьшенные изображения и может пропустить мелкие детали; невидимые данные и действия PDF не сравниваются.";
  assert.match(translateStatus(compareNotice, "ja"), /^4組中2組/);
  assert.doesNotMatch(translateStatus(compareNotice, "ja"), /[А-Яа-яЁё]/);
  assert.equal(translatePrompt("Удалить поле «Подпись»?", "ja"), "フィールド「Подпись」を削除しますか？");
  assert.equal(translatePrompt("Удалить копию «秘密の文書.pdf»?", "en"), "Delete recovery copy “秘密の文書.pdf”?");
  assert.equal(translatePrompt("Пользовательский текст", "ja"), "Пользовательский текст");
  const dynamicMessages = ["Выполнено шагов: 3", "Визуально проверено страниц: 2 из 5…", "Список полей (2)", "Страница 7", "Страница 7 · ", "Найдено строк: 12", "Результат 2 из 5 · OCR, только поиск", "Страница 2 из 5. Проверьте углы.", "Обработка 2 из 5…", "Распознавание 2 / 4…", "Добавлено: 3", "Пропущено результатов OCR: 3. Измените слой распознавания отдельно.", "Извлечено изображений: 3; пропущено: 1", "Копия подготовлена · 3 стр. · 20 КБ", "Пароль вставленного файла 2"];
  for (const message of dynamicMessages) {
    assert.notEqual(translateStatus(message, "ja"), message, message);
    assert.doesNotMatch(translateStatus(message, "ja"), /[А-Яа-яЁё]/, message);
  }
});

test("switching languages and later mutations leave document data, input and filenames intact", { skip: !nodeModule.stripTypeScriptTypes }, async () => {
  const { mountTranslations } = await load("../src/ui/i18n.ts");
  const makeElement = ({ user = false, option = false, staticOption = false, weight = false, staticInput = false, toast = false, inModal = false, attrs = {} } = {}) => ({
    id: "", user, attrs: new Map(Object.entries(attrs)),
    matches(selector) { return (selector === "option[value]" && option) || (selector === "#inspector select[data-prop='weight'] option" && weight) || (selector.startsWith("#pageNo,") && staticInput); },
    closest(selector) {
      if (selector.startsWith("input, textarea")) return this.user ? this : null;
      if (selector === "#modal") return inModal ? this : null;
      if (selector === "#fieldValue, [data-i18n-user]") return option && !staticOption ? this : null;
      if (selector.startsWith("#rotation,")) return staticOption ? this : null;
      if (selector === "#toast, #flowResults") return toast ? this : null;
      if (selector.includes("header,")) return inModal ? null : this;
      return null;
    },
    getAttribute(name) { return this.attrs.get(name) ?? null; },
    hasAttribute(name) { return this.attrs.has(name); },
    setAttribute(name, value) { this.attrs.set(name, value); },
    querySelectorAll() { return []; },
  });
  const root = makeElement();
  const languageGroup = makeElement({ attrs: { "aria-label": "Язык интерфейса" } });
  const ui = { parentElement: makeElement({ attrs: { title: "Текст" } }), nodeValue: "Текст" };
  const filename = { parentElement: makeElement({ user: true }), nodeValue: "Текст" };
  const documentText = { parentElement: makeElement({ user: true, inModal: true }), nodeValue: "Подпись" };
  const input = { parentElement: makeElement({ user: true, inModal: true, attrs: { title: "Текст", value: "Подпись" } }), nodeValue: "Неверный пароль" };
  const safeInput = makeElement({ user: true, staticInput: true, inModal: true, attrs: { "aria-label": "Найти", value: "Подпись" } });
  const download = { parentElement: makeElement(), nodeValue: "Скачать" };
  const nativeLanguage = { parentElement: makeElement({ user: true }), nodeValue: "Русский" };
  const nativeOption = { parentElement: makeElement({ user: true, option: true, inModal: true }), nodeValue: "Русский" };
  const staticChoice = { parentElement: makeElement({ user: true, option: true, staticOption: true, inModal: true, attrs: { value: "black" } }), nodeValue: "Чёрная" };
  const userChoice = { parentElement: makeElement({ user: true, option: true, inModal: true }), nodeValue: "Чёрная" };
  const weightParent = makeElement({ user: true, weight: true });
  weightParent.textContent = "Жирный";
  const weight = { parentElement: weightParent, nodeValue: "Жирный" };
  const dynamic = { parentElement: makeElement({ inModal: true }), nodeValue: "Результат 2 из 5 · OCR, только поиск" };
  const toast = { parentElement: makeElement({ toast: true }), nodeValue: "Неверный пароль" };
  const unknownToast = { parentElement: makeElement({ toast: true }), nodeValue: "Текст" };
  const nodes = [ui, filename, documentText, input, download, nativeLanguage, nativeOption, staticChoice, userChoice, weight, dynamic, toast, unknownToast];
  root.querySelectorAll = () => [ui.parentElement, input.parentElement, safeInput, languageGroup];
  let notify;
  const old = { document: globalThis.document, NodeFilter: globalThis.NodeFilter, MutationObserver: globalThis.MutationObserver, window: globalThis.window };
  let shownPrompt = "", shownDefault = "";
  globalThis.window = { confirm(message) { shownPrompt = message; return true; }, prompt(message, value) { shownPrompt = message; shownDefault = value; return value; } };
  globalThis.document = {
    body: {}, documentElement: { lang: "ru" },
    querySelectorAll: () => [root],
    createTreeWalker() { let i = -1; return { nextNode() { i++; return i < nodes.length; }, get currentNode() { return nodes[i]; } }; },
  };
  globalThis.NodeFilter = { SHOW_TEXT: 4 };
  globalThis.MutationObserver = class { constructor(callback) { notify = callback; } observe() {} };
  try {
    let language = "en";
    const refresh = mountTranslations(() => language, () => "redact");
    assert.equal(ui.nodeValue, "Text");
    assert.equal(download.nodeValue, "Download");
    assert.equal(languageGroup.getAttribute("aria-label"), "Interface language");
    assert.equal(window.confirm("Удалить поле «Подпись»?"), true);
    assert.equal(shownPrompt, "Delete field “Подпись”?");
    assert.equal(nativeLanguage.nodeValue, "Русский");
    assert.equal(nativeOption.nodeValue, "Русский");
    assert.equal(ui.parentElement.getAttribute("title"), "Text");
    assert.equal(input.parentElement.getAttribute("title"), "Текст");
    assert.equal(input.parentElement.getAttribute("value"), "Подпись");
    assert.equal(safeInput.getAttribute("aria-label"), "Find");
    assert.equal(safeInput.getAttribute("value"), "Подпись");
    assert.equal(staticChoice.parentElement.getAttribute("value"), "black");
    assert.equal(filename.nodeValue, "Текст");
    assert.equal(documentText.nodeValue, "Подпись");
    assert.equal(input.nodeValue, "Неверный пароль");
    assert.equal(staticChoice.nodeValue, "Black");
    assert.equal(userChoice.nodeValue, "Чёрная");
    assert.equal(weight.nodeValue, "Bold");
    assert.equal(weightParent.getAttribute("value"), "Жирный");
    assert.equal(dynamic.nodeValue, "Result 2 of 5 · OCR, search only");
    assert.equal(toast.nodeValue, "Incorrect password");
    assert.equal(unknownToast.nodeValue, "Текст");
    assert.equal(document.documentElement.lang, "en");
    dynamic.nodeValue = "Найдено строк: 12";
    notify(); await Promise.resolve();
    assert.equal(dynamic.nodeValue, "Matching lines: 12");
    language = "ja"; refresh();
    assert.equal(document.documentElement.lang, "ja");
    assert.equal(ui.nodeValue, "テキスト");
    assert.equal(download.nodeValue, "ダウンロード");
    assert.equal(languageGroup.getAttribute("aria-label"), "表示言語");
    assert.equal(window.prompt("Введите пароль сохранённой копии для проверки удаления", "Подпись"), "Подпись");
    assert.equal(shownPrompt, "削除を確認するため、保存したコピーのパスワードを入力してください");
    assert.equal(shownDefault, "Подпись");
    assert.equal(nativeLanguage.nodeValue, "Русский");
    assert.equal(nativeOption.nodeValue, "Русский");
    assert.equal(filename.nodeValue, "Текст");
    assert.equal(documentText.nodeValue, "Подпись");
    assert.equal(input.parentElement.getAttribute("value"), "Подпись");
    assert.equal(staticChoice.nodeValue, "黒");
    assert.equal(weight.nodeValue, "太字");
    assert.equal(weightParent.getAttribute("value"), "Жирный");
    assert.equal(dynamic.nodeValue, "一致した行：12");
    language = "ru"; refresh();
    assert.equal(ui.nodeValue, "Текст");
    assert.equal(staticChoice.nodeValue, "Чёрная");
    assert.equal(weight.nodeValue, "Жирный");
    assert.equal(weightParent.getAttribute("value"), "Жирный");
    assert.equal(ui.parentElement.getAttribute("title"), "Текст");
    assert.equal(dynamic.nodeValue, "Найдено строк: 12");
    assert.equal(filename.nodeValue, "Текст");
    assert.equal(input.nodeValue, "Неверный пароль");
  } finally { Object.assign(globalThis, old); }
});


test("every fixed interface dictionary entry has a Japanese translation", { skip: !nodeModule.stripTypeScriptTypes }, async () => {
  const { translate } = await load("../src/ui/i18n.ts");
  const source = await readFile(new URL("../src/ui/i18n.ts", import.meta.url), "utf8");
  const keys = new Set([...source.matchAll(/"([^"\n]*[А-Яа-яЁё][^"\n]*)"\s*:\s*"([^"\n]*)"/g)].map((match) => match[1]));
  assert.ok(keys.size > 400);
  assert.deepEqual([...keys].filter((key) => translate(key, "ja") === key), []);
});

test("language setting survives a fresh storage module", { skip: !nodeModule.stripTypeScriptTypes }, async () => {
  const oldWindow = globalThis.window;
  const values = new Map();
  globalThis.window = { localStorage: {
    setItem(key, value) { values.set(key, value); },
    getItem(key) { return values.get(key) ?? null; },
    removeItem(key) { values.delete(key); },
  } };
  try {
    const { settingsStorage, KEYS } = await load("../src/state/storage.ts");
    assert.equal(settingsStorage().set(KEYS.settings, { language: "en", recovery: false }), true);
    const reloaded = await load("../src/state/storage.ts");
    assert.deepEqual(reloaded.settingsStorage().get(KEYS.settings, {}), { language: "en", recovery: false });
  } finally { globalThis.window = oldWindow; }
});

test("changing the app setting persists across a fresh app instance", async () => {
  const { createServer } = await import("vite");
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { fileURLToPath } = await import("node:url");
  const cacheDir = await mkdtemp(fileURLToPath(new URL("./.i18n-cache-", import.meta.url)));
  const oldWindow = globalThis.window;
  const values = new Map();
  globalThis.window = { localStorage: {
    setItem(key, value) { values.set(key, value); },
    getItem(key) { return values.get(key) ?? null; },
    removeItem(key) { values.delete(key); },
  } };
  const createApp = () => createServer({ configFile: false, cacheDir, optimizeDeps: { noDiscovery: true, include: [] }, logLevel: "silent", server: { middlewareMode: true, watch: { ignored: ["**/*"] } }, appType: "custom" });
  let first, second;
  try {
    first = await createApp();
    const app = await first.ssrLoadModule("/src/state/actions.ts");
    assert.equal(app.store.get().settings.language, "ru");
    assert.equal(app.updateSettings({ language: "en" }), true);
    assert.equal(app.store.get().settings.language, "en");
    await first.close(); first = undefined;
    second = await createApp();
    const reloaded = await second.ssrLoadModule("/src/state/actions.ts");
    assert.equal(reloaded.store.get().settings.language, "en");
    assert.equal(reloaded.updateSettings({ language: "ja" }), true);
    assert.equal(JSON.parse(values.get("fude-pdf.settings.v1")).language, "ja");
    await second.close(); second = await createApp();
    const japanese = await second.ssrLoadModule("/src/state/actions.ts");
    assert.equal(japanese.store.get().settings.language, "ja");
    assert.equal(japanese.updateSettings({ language: "ru" }), true);
    assert.equal(JSON.parse(values.get("fude-pdf.settings.v1")).language, "ru");
  } finally {
    await first?.close(); await second?.close();
    globalThis.window = oldWindow;
    await rm(cacheDir, { recursive: true, force: true });
  }
});
