// Application actions: everything that changes the state or talks to the engine.
// Components call these; they never touch the engine directly.
import { EngineClient, isEngineError, type Applied, type PageSource } from "../engine/client";
import { adoptFontMetrics } from "../engine/metrics";
import type { EngineError, ExportOptions, ExportReport, Glyph, Operation, Overlay, PageId, PlacedImage, Snapshot } from "../engine/types";
import { saveFile } from "../ui/download";
import { KEYS, idbClear, idbDelete, idbGet, idbPut, settingsStorage } from "./storage";
import { type AppState, type DialogState, type DocState, type DocRuntime, type Mode, type RecentFile, type Selection, type Tool, type ZoomMode, Store, patchDoc, runtimeOf, runtimes } from "./store";

export const EMPTY_SNAPSHOT: Snapshot = {
  view: { revision: 0, canUndo: false, canRedo: false, pages: [], objects: {}, fields: [], ocr: {}, metadata: {}, bookmarks: [] },
  flags: { encrypted: false, openedWithPassword: false, printAllowed: true, copyAllowed: true, modifyAllowed: true, annotateAllowed: true, signed: false, xfa: false, hasForms: false, formFields: 0, pages: 0, pdfVersion: "" },
  outline: [],
  ocrPages: [],
  warnings: [],
  base: { version: 0, dirty: true },
  render: [],
};

const storage = settingsStorage();
const initialSettings = { recovery: false, recent: false, language: "ru" as const, ...storage.get<Partial<AppState["settings"]>>(KEYS.settings, {}) };
if (initialSettings.language !== "ru" && initialSettings.language !== "en" && initialSettings.language !== "ja") initialSettings.language = "ru";
const systemDark = typeof matchMedia === "function" && matchMedia("(prefers-color-scheme: dark)").matches;

export const store = new Store({
  docs: [],
  active: null,
  theme: storage.get<"light" | "dark">(KEYS.theme, systemDark ? "dark" : "light"),
  dialog: null,
  toast: null,
  recent: initialSettings.recent ? storage.get<RecentFile[]>(KEYS.recent, []).filter((item) => item && typeof item.name === "string") : [],
  // Both switches stay off until the user agrees: nothing about files is kept by default.
  settings: initialSettings,
  opening: false,
});

/** Imperative events between components (scrolling to a page, focusing an object). */
type EventMap = { goPage: { docId: number; index: number; smooth: boolean }; focusObject: { docId: number; pageId: number; objectId: number }; zoomTo: { docId: number; mode: ZoomMode; value?: number }; redraw: { docId: number } };
const listeners = new Map<keyof EventMap, Set<(payload: any) => void>>();

export function emit<K extends keyof EventMap>(name: K, payload: EventMap[K]): void {
  for (const listener of listeners.get(name) ?? []) listener(payload);
}

export function on<K extends keyof EventMap>(name: K, listener: (payload: EventMap[K]) => void): () => void {
  if (!listeners.has(name)) listeners.set(name, new Set());
  listeners.get(name)!.add(listener);
  return () => listeners.get(name)?.delete(listener);
}

// ----- notices -----------------------------------------------------------------------

let toastTimer = 0;

export function toast(message: string, ms = 3400): void {
  window.clearTimeout(toastTimer);
  store.set((state) => ({ ...state, toast: message }));
  toastTimer = window.setTimeout(() => store.set((state) => (state.toast === message ? { ...state, toast: null } : state)), ms);
}

export function reportError(error: unknown): void {
  if (isEngineError(error)) {
    toast(error.code === "cancelled" ? "Операция отменена" : error.message, error.code === "cancelled" ? 2500 : 6000);
    if (error.code !== "cancelled") console.warn("[fude]", error.code, error.message);
    return;
  }
  if (error instanceof Error) {
    toast(error.message || "Неизвестная ошибка", 6000);
    console.warn("[fude]", error);
    return;
  }
  toast("Неизвестная ошибка", 6000);
}

// ----- long operations ----------------------------------------------------------------

const refreshing = new Map<number, Promise<void>>();

/** Runs an engine call with a busy label that appears when the call takes long. */
async function track<T>(docId: number, label: string | null, run: () => Promise<T>): Promise<T> {
  let shown = false;
  const timer = window.setTimeout(() => {
    store.set(state => patchDoc(state, docId, doc => {
      if (doc.busy) return doc;
      shown = true;
      return { ...doc, busy: label ?? "Обработка…" };
    }));
  }, 900);
  try {
    return await run();
  } finally {
    window.clearTimeout(timer);
    if (shown) store.set((state) => patchDoc(state, docId, (doc) => (doc.busy ? { ...doc, busy: null } : doc)));
  }
}

/** Work done outside the engine (OCR, camera) registers here so that «Отменить» stops it. */
const cancelHandlers = new Set<() => void>();

export function registerCancel(handler: () => void): () => void {
  cancelHandlers.add(handler);
  return () => cancelHandlers.delete(handler);
}

/** Stops the running call: work registered by features first, then the engine call. */
export async function cancelOperation(docId: number): Promise<void> {
  for (const handler of Array.from(cancelHandlers)) {
    try {
      handler();
    } catch (error) {
      console.warn("[fude] cancel handler", error);
    }
  }
  const runtime = runtimeOf(docId);
  if (runtime.client.busy) runtime.client.cancel();
}

// ----- state adoption ------------------------------------------------------------------

function mergeLayouts(doc: DocState, snapshot: Snapshot): DocState["layouts"] {
  if (!snapshot.layouts) return doc.layouts;
  const layouts = { ...doc.layouts };
  for (const [page, entries] of Object.entries(snapshot.layouts)) {
    layouts[page] = { ...(layouts[page] ?? {}), ...entries };
  }
  return layouts;
}

function normalizeSelection(doc: DocState): Selection {
  const selection = doc.selection;
  if (!selection) return null;
  if (selection.kind === "object") {
    return (doc.snapshot.view.objects[String(selection.pageId)] ?? []).some((object) => object.id === selection.objectId) ? selection : null;
  }
  if (selection.kind === "pages") {
    const ids = selection.pageIds.filter((id) => doc.snapshot.view.pages.some((page) => page.id === id));
    return ids.length ? { ...selection, pageIds: ids } : null;
  }
  return doc.snapshot.view.pages.some((page) => page.id === selection.pageId) ? selection : null;
}

function shownWarnings(doc: DocState, snapshot: Snapshot): { warnings: DocState["warnings"]; fresh: string[] } {
  const fresh = snapshot.warnings.filter((message) => !doc.warnings.includes(message));
  return { warnings: fresh.length ? [...doc.warnings, ...fresh] : doc.warnings, fresh };
}

export function adoptSnapshot(docId: number, snapshot: Snapshot): void {
  let fresh: string[] = [];
  let revisionBefore = snapshot.view.revision;
  store.set((state) =>
    patchDoc(state, docId, (doc) => {
      revisionBefore = doc.snapshot.view.revision;
      const warnings = shownWarnings(doc, snapshot);
      fresh = warnings.fresh;
      const page = Math.min(doc.page, Math.max(0, snapshot.view.pages.length - 1));
      return { ...doc, snapshot, layouts: mergeLayouts(doc, snapshot), status: "ready", error: null, selection: normalizeSelection({ ...doc, snapshot }), page, warnings: warnings.warnings };
    }),
  );
  if (fresh.length) toast(fresh.join(" "), 8000);
  if (snapshot.base.dirty) void refreshBase(docId);
  // A changed document with unsaved work gets a recovery copy when the user allowed them.
  if (snapshot.view.revision !== revisionBefore && store.get().settings.recovery) void import("./recovery").then((module) => module.scheduleRecovery(docId));
}

/** Fetches the page content for the viewer when the engine says the old copy is stale. */
export function refreshBase(docId: number): Promise<void> {
  const running = refreshing.get(docId);
  if (running) return running;
  const runtime = runtimeOf(docId);
  const task = (async () => {
    try {
      const result = await runtime.client.baseBytes();
      store.set((state) =>
        patchDoc(state, docId, (doc) => {
          if (doc.base && doc.base.version >= result.value.version && result.value.snapshot.base.dirty) return doc;
          const next: DocState = { ...doc, base: { version: result.value.version, bytes: result.bytes } };
          return next;
        }),
      );
      adoptSnapshot(docId, result.value.snapshot);
    } catch (error) {
      reportError(error);
    } finally {
      refreshing.delete(docId);
    }
  })();
  refreshing.set(docId, task);
  return task;
}

// ----- documents ----------------------------------------------------------------------

let nextDocId = 1;

export function currentDoc(): DocState | null {
  const state = store.get();
  return state.active === null ? null : (state.docs.find((doc) => doc.id === state.active) ?? null);
}

export function requireDoc(): DocState {
  const doc = currentDoc();
  if (!doc || doc.status !== "ready") throw new Error("Документ не открыт");
  return doc;
}

export function runtime(docId?: number): DocRuntime {
  return runtimeOf(docId ?? requireDoc().id);
}

function makeDocument(name: string, file: NonNullable<DocState["file"]>): { doc: DocState; runtime: DocRuntime } {
  const id = nextDocId++;
  const client = new EngineClient();
  const doc: DocState = {
    id,
    name,
    status: "opening",
    error: null,
    snapshot: EMPTY_SNAPSHOT,
    layouts: {},
    base: null,
    file,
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
  const runtime = { client, images: new Map(), sources: new Map(), glyphs: new Map(), placed: new Map() };
  runtimes.set(id, runtime);
  client.onCrash = () => toast("Движок остановился. Документ будет восстановлен из исходного файла", 6000);
  return { doc, runtime };
}

export async function openDocument(input: { bytes: Uint8Array; name: string; handle?: FileSystemFileHandle | null }, options: { password?: string; activate?: boolean } = {}): Promise<number> {
  const name = input.name.replace(/\.pdf$/i, "") + ".pdf";
  const prior = store.get().active;
  const created = makeDocument(name, { name: input.name, size: input.bytes.byteLength, handle: input.handle ?? null });
  const { doc, runtime } = created;
  recoveryBytes.set(doc.id, input.bytes);
  store.set((state) => ({ ...state, docs: [...state.docs, doc], active: options.activate === false ? state.active : doc.id, opening: true }));
  try {
    const snapshot = await runtime.client.open(input.bytes, options.password);
    void adoptFontMetrics(runtime.client);
    recoveryBytes.delete(doc.id);
    adoptSnapshot(doc.id, snapshot);
    await refreshBase(doc.id);
    rememberFile(doc.file!);
  } catch (error) {
    if (isEngineError(error) && error.code === "password") {
      store.set((state) => ({ ...state, opening: false, docs: state.docs.map((item) => (item.id === doc.id ? { ...item, status: "password" } : item)) }));
      return doc.id;
    }
    store.set((state) => ({ ...state, opening: false, docs: state.docs.filter((item) => item.id !== doc.id), active: state.active === doc.id ? (state.docs.find(item => item.id === prior)?.id ?? state.docs.find((item) => item.id !== doc.id)?.id ?? null) : state.active }));
    runtime.client.dispose();
    runtimes.delete(doc.id);
    recoveryBytes.delete(doc.id);
    throw error;
  }
  store.set((state) => ({ ...state, opening: false }));
  return doc.id;
}

/** Bytes of documents waiting for their password, kept only until they open or are closed. */
export const recoveryBytes = new Map<number, Uint8Array>();

export async function openWithPassword(docId: number, password: string): Promise<boolean> {
  const doc = store.get().docs.find((item) => item.id === docId);
  const bytes = recoveryBytes.get(docId);
  if (!doc || !bytes) return false;
  updateDoc(docId, (item) => ({ ...item, status: "opening", error: null }));
  try {
    const snapshot = await runtimeOf(docId).client.open(bytes, password);
    void adoptFontMetrics(runtimeOf(docId).client);
    recoveryBytes.delete(docId);
    adoptSnapshot(docId, snapshot);
    await refreshBase(docId);
    if (doc.file) rememberFile(doc.file);
    return true;
  } catch (error) {
    if (isEngineError(error) && error.code === "password") {
      toast("Неверный пароль", 4000);
      updateDoc(docId, (item) => ({ ...item, status: "password", error }));
    } else {
      reportError(error);
      await closeDocument(docId);
    }
    return false;
  }
}

export async function closeDocument(docId: number, options: { silent?: boolean } = {}): Promise<void> {
  const runtime = runtimes.get(docId);
  runtime?.client.dispose();
  runtimes.delete(docId);
  recoveryBytes.delete(docId);
  store.set((state) => {
    const index = state.docs.findIndex((doc) => doc.id === docId);
    const docs = state.docs.filter((doc) => doc.id !== docId);
    const wasActive = state.active === docId;
    const active = wasActive ? (docs[Math.min(index, docs.length - 1)]?.id ?? null) : state.active;
    return { ...state, docs, active, dialog: wasActive ? null : state.dialog };
  });
  if (!options.silent) void import("./recovery").then((module) => module.forgetRecovery(docId));
}

export function activateDocument(docId: number): void {
  store.set((state) => ({ ...state, active: docId, dialog: null }));
}

// ----- recent files -------------------------------------------------------------------

let recentGeneration = 0;
let recentWrites: Promise<void> = Promise.resolve();
function queueRecent(task: () => Promise<void>): void {
  recentWrites = recentWrites.then(task).catch((error) => console.warn("[fude] recent files", error));
}

if (!initialSettings.recent) {
  storage.remove(KEYS.recent);
  queueRecent(async () => { await idbClear("handles"); });
}

function handleKey(file: { name: string; size: number }): string {
  return `${file.name}:${file.size}`;
}

export function rememberFile(file: NonNullable<DocState["file"]>): void {
  const entry: RecentFile = { name: file.name, size: file.size, openedAt: Date.now(), handle: file.handle };
  const recent = [entry, ...store.get().recent.filter((item) => handleKey(item) !== handleKey(entry))].slice(0, 12);
  store.set((state) => ({ ...state, recent }));
  // The list and the stored file handle are kept only while the user wants recent files.
  if (store.get().settings.recent) {
    storage.set(KEYS.recent, recent.map((item) => ({ ...item, handle: null })));
    if (file.handle) {
      const handle = file.handle;
      const generation = recentGeneration;
      queueRecent(async () => { if (generation === recentGeneration && store.get().settings.recent) await idbPut("handles", handle, handleKey(file)); });
    }
  }
}

/** Changes the interface settings; `false` when they could not be stored in this browser. */
export function updateSettings(patch: Partial<AppState["settings"]>): boolean {
  if (patch.recent === false) {
    recentGeneration++;
    storage.remove(KEYS.recent);
    queueRecent(async () => { if (!(await idbClear("handles"))) toast("Не удалось удалить сохранённые разрешения к файлам", 6000); });
  }
  store.set((state) => ({ ...state, settings: { ...state.settings, ...patch }, recent: patch.recent === false ? [] : state.recent }));
  return storage.set(KEYS.settings, store.get().settings);
}

export async function recentHandle(file: { name: string; size: number }): Promise<FileSystemFileHandle | null> {
  return (await idbGet<FileSystemFileHandle>("handles", handleKey(file))) ?? null;
}

export function forgetRecent(name: string, size: number): void {
  const recent = store.get().recent.filter((item) => handleKey(item) !== handleKey({ name, size }));
  store.set((state) => ({ ...state, recent }));
  if (store.get().settings.recent) storage.set(KEYS.recent, recent.map((item) => ({ ...item, handle: null })));
  else storage.remove(KEYS.recent);
  queueRecent(() => idbDelete("handles", handleKey({ name, size })));
}

// ----- commands -----------------------------------------------------------------------

function labelFor(operation: Operation): string | null {
  switch (operation.op) {
    case "redact":
      return "Удаление данных…";
    case "replaceText":
      return "Изменение текста…";
    case "flatten":
      return "Объединение слоев…";
    case "replaceImage":
      return "Замена изображения…";
    case "compress":
      return "Сжатие…";
    case "insertPages":
      return "Вставка страниц…";
    case "splitPage":
      return "Разрезание страницы…";
    default:
      return null;
  }
}

/** Applies one command; the result is `null` when the engine refused it. */
export async function applyOp(docId: number, operation: Operation, label: string | null = null): Promise<Applied | null> {
  const runtime = runtimeOf(docId);
  try {
    const result = await track(docId, label === undefined ? labelFor(operation) : label, () => runtime.client.apply(operation));
    adoptSnapshot(docId, result.snapshot);
    return result;
  } catch (error) {
    reportError(error);
    if (isEngineError(error) && error.code === "cancelled") await recover(docId);
    return null;
  }
}

export async function recover(docId: number): Promise<void> {
  const runtime = runtimeOf(docId);
  try {
    const snapshot = await track(docId, "Восстановление документа…", () => runtime.client.view());
    adoptSnapshot(docId, snapshot);
  } catch (error) {
    reportError(error);
  }
}

/** Applies several commands; stops at the first failure. */
export async function applyMany(docId: number, operations: Operation[], label?: string): Promise<boolean> {
  const runtime = runtimeOf(docId);
  try {
    let last: Snapshot | null = null;
    // Every answer carries the layouts of the pages it touched; keep them all.
    const layouts: NonNullable<Snapshot["layouts"]> = {};
    await track(docId, label ?? null, async () => {
      for (const operation of operations) {
        last = (await runtime.client.apply(operation)).snapshot;
        Object.assign(layouts, last.layouts ?? {});
      }
    });
    // The compiler cannot see what the loop assigned; read it through a fresh name.
    const final = last as Snapshot | null;
    if (final) adoptSnapshot(docId, { ...final, layouts });
    return true;
  } catch (error) {
    reportError(error);
    if (isEngineError(error) && error.code === "cancelled") await recover(docId);
    return false;
  }
}

export async function undo(docId: number): Promise<void> {
  const runtime = runtimeOf(docId);
  try {
    const result = await track(docId, null, () => runtime.client.undo());
    if (result.undone) adoptSnapshot(docId, result.snapshot);
  } catch (error) {
    reportError(error);
    if (isEngineError(error) && error.code === "cancelled") await recover(docId);
  }
}

export async function redo(docId: number): Promise<void> {
  const runtime = runtimeOf(docId);
  try {
    const result = await track(docId, null, () => runtime.client.redo());
    if (result.redone) adoptSnapshot(docId, result.snapshot);
  } catch (error) {
    reportError(error);
    if (isEngineError(error) && error.code === "cancelled") await recover(docId);
  }
}

/**
 * Runs long work under the busy pill with its label. `task` receives `signal`, which is
 * aborted when the user presses «Отменить»; `setLabel` changes the text of the pill
 * (progress). The result tells success from failure: a failure is already reported.
 */
export async function runCancellable<T>(docId: number, label: string, task: (signal: AbortSignal, setLabel: (label: string) => void) => Promise<T>): Promise<{ ok: true; value: T } | { ok: false }> {
  const controller = new AbortController();
  const unregister = registerCancel(() => controller.abort());
  const setLabel = (text: string) => store.set((state) => patchDoc(state, docId, (doc) => (doc.busy === text ? doc : { ...doc, busy: text })));
  setLabel(label);
  try {
    const value = await task(controller.signal, setLabel);
    return { ok: true, value };
  } catch (error) {
    if (!controller.signal.aborted) reportError(error);
    return { ok: false };
  } finally {
    unregister();
    store.set((state) => patchDoc(state, docId, (doc) => (doc.busy ? { ...doc, busy: null } : doc)));
  }
}

/** Runs a long engine call with a busy label and cancellation. */
export async function runTask<T>(docId: number, label: string, task: () => Promise<T>): Promise<T | null> {
  const runtime = runtimeOf(docId);
  store.set((state) => patchDoc(state, docId, (doc) => ({ ...doc, busy: label })));
  try {
    return await task();
  } catch (error) {
    reportError(error);
    if (isEngineError(error) && error.code === "cancelled") await recover(docId);
    return null;
  } finally {
    store.set((state) => patchDoc(state, docId, (doc) => (doc.busy ? { ...doc, busy: null } : doc)));
  }
}

// ----- images -------------------------------------------------------------------------

/** Registers a PNG or JPEG for `image` objects; returns the registry index. */
export async function addImage(docId: number, bytes: Uint8Array, name: string): Promise<number | null> {
  const runtime = runtimeOf(docId);
  try {
    if (bytes.byteLength > 25 * 1024 * 1024) throw new Error("Изображение больше 25 МБ");
    const bitmap = await createImageBitmap(new Blob([bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer])).catch(() => null);
    const src = await runtime.client.addImage(bytes);
    runtime.images.set(src, { bytes, name, width: bitmap?.width ?? 0, height: bitmap?.height ?? 0, bitmap });
    return src;
  } catch (error) {
    reportError(error);
    return null;
  }
}

// ----- page data caches ---------------------------------------------------------------

/** Glyphs of a page: what search, selection and copy use. */
export async function glyphsFor(docId: number, pageId: PageId): Promise<Glyph[]> {
  const runtime = runtimeOf(docId);
  const doc = store.get().docs.find((item) => item.id === docId);
  if (!doc) return [];
  const cached = runtime.glyphs.get(pageId);
  if (cached && cached.revision === doc.snapshot.view.revision) return cached.glyphs;
  const glyphs = await runtime.client.pageText(pageId);
  runtime.glyphs.set(pageId, { revision: doc.snapshot.view.revision, glyphs });
  return glyphs;
}

/** Images the page draws itself (candidates for replacement). */
export async function placedFor(docId: number, pageId: PageId): Promise<PlacedImage[]> {
  const runtime = runtimeOf(docId);
  const doc = store.get().docs.find((item) => item.id === docId);
  if (!doc) return [];
  const cached = runtime.placed.get(pageId);
  if (cached && cached.revision === doc.snapshot.view.revision) return cached.images;
  const images = await runtime.client.pageImages(pageId);
  runtime.placed.set(pageId, { revision: doc.snapshot.view.revision, images });
  return images;
}

// ----- interface state ------------------------------------------------------------------

export function openDialog(dialog: DialogState): void {
  store.set((state) => ({ ...state, dialog }));
}

export function closeDialog(): void {
  store.set((state) => ({ ...state, dialog: null }));
}

export function setTheme(theme: "light" | "dark"): void {
  store.set((state) => ({ ...state, theme }));
  storage.set(KEYS.theme, theme);
}

export function toggleTheme(): void {
  setTheme(store.get().theme === "dark" ? "light" : "dark");
}

export function updateDoc(docId: number, patch: (doc: DocState) => DocState): void {
  store.set((state) => patchDoc(state, docId, patch));
}

export function select(docId: number, selection: Selection): void {
  store.set((state) => patchDoc(state, docId, (doc) => (sameSelection(doc.selection, selection) ? doc : { ...doc, selection })));
}

function sameSelection(a: Selection, b: Selection): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  if (a.kind !== b.kind) return false;
  if (a.kind === "object" && b.kind === "object") return a.pageId === b.pageId && a.objectId === b.objectId;
  if (a.kind === "text" && b.kind === "text") return a.pageId === b.pageId && a.glyphs.join() === b.glyphs.join();
  if (a.kind === "pages" && b.kind === "pages") return a.pageIds.join() === b.pageIds.join();
  return false;
}

export function setTool(docId: number, tool: Tool): void {
  store.set((state) => patchDoc(state, docId, (doc) => (doc.tool === tool ? doc : { ...doc, tool, selection: tool === "pointer" ? doc.selection : doc.selection?.kind === "object" ? doc.selection : null })));
}

export function setMode(docId: number, mode: Mode): void {
  const tool = mode === "mark" ? "highlight" : mode === "forms" || mode === "ocr" ? "pointer" : "pointer";
  store.set((state) => patchDoc(state, docId, (doc) => (doc.mode === mode ? doc : { ...doc, mode, tool })));
}

export function setZoom(docId: number, mode: ZoomMode, value?: number): void {
  store.set((state) => patchDoc(state, docId, (doc) => ({ ...doc, zoomMode: mode, zoom: mode === "manual" && value ? value : doc.zoom })));
  emit("zoomTo", { docId, mode, value });
}

export function goPage(docId: number, index: number, smooth = false): void {
  const doc = store.get().docs.find((item) => item.id === docId);
  if (!doc) return;
  const pages = doc.snapshot.view.pages;
  if (!pages.length) return;
  const page = Math.max(0, Math.min(pages.length - 1, Math.round(index)));
  store.set((state) => patchDoc(state, docId, (item) => (item.page === page ? item : { ...item, page })));
  emit("goPage", { docId, index: page, smooth });
}

export function stepPage(docId: number, delta: number): void {
  const doc = store.get().docs.find((item) => item.id === docId);
  if (doc) goPage(docId, doc.page + delta);
}

/** The page a selection is on, as an index in the document. */
export function selectionObject(doc: DocState): Overlay | null {
  const selection = doc.selection;
  if (!selection || selection.kind !== "object") return null;
  return (doc.snapshot.view.objects[String(selection.pageId)] ?? []).find((object) => object.id === selection.objectId) ?? null;
}

export function markSaved(docId: number): void {
  store.set((state) => patchDoc(state, docId, (doc) => ({ ...doc, savedRevision: doc.snapshot.view.revision, dirtyName: false })));
  void import("./recovery").then((module) => module.forgetRecovery(docId));
}

/** Opens a second PDF for inserting pages and keeps its bytes for the viewer. */
export async function addSource(docId: number, bytes: Uint8Array, password?: string): Promise<PageSource | null> {
  const runtime = runtimeOf(docId);
  try {
    const source = await runtime.client.addSource(bytes, password);
    const kept = runtime.client.keptSource(source.source);
    if (kept) runtime.sources.set(source.source, kept);
    return source;
  } catch (error) {
    reportError(error);
    return null;
  }
}

/** Bytes of the document as the engine writes them, with the report of the write. */
export async function exportBytes(docId: number, options: ExportOptions = {}): Promise<{ report: ExportReport; bytes: Uint8Array } | null> {
  const doc = store.get().docs.find((item) => item.id === docId);
  if (!doc || doc.status !== "ready") return null;
  const runtime = runtimeOf(docId);
  try {
    const result = await track(docId, "Подготовка копии…", () => runtime.client.export(options));
    // A failed check means the copy may differ from the draft; say which one.
    const failed = result.value.checks.find(item => !item.ok);
    if (failed) throw new Error(`Проверка копии не пройдена. ${failed.name}: ${failed.detail}`);
    for (const warning of result.value.warnings) toast(warning, 9000);
    return { report: result.value, bytes: result.bytes };
  } catch (error) {
    reportError(error);
    return null;
  }
}

/** Downloads a copy of the document as PDF and marks the draft as saved. */
export async function savePdfCopy(docId: number, options: ExportOptions & { name?: string } = {}): Promise<{ report: ExportReport; bytes: Uint8Array } | null> {
  const doc = store.get().docs.find((item) => item.id === docId);
  if (!doc) return null;
  const result = await exportBytes(docId, options);
  if (!result) return null;
  saveFile({ bytes: result.bytes, name: options.name ?? doc.name.replace(/\.pdf$/i, "") + ".pdf", mime: "application/pdf" });
  if (store.get().docs.find(item => item.id === docId)?.snapshot.view.revision === doc.snapshot.view.revision) markSaved(docId);
  return result;
}

export function errorOf(error: unknown): EngineError | null {
  return isEngineError(error) ? error : null;
}
