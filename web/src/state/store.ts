// Application state: open documents (tabs), the active one, and interface settings.
// Components subscribe and re-render from it; the engine and PDF.js objects live in
// non-reactive companions (`DocRuntime`) so they are never cloned or compared.
import type { EngineError, PageInfo, Snapshot, TextLayout } from "../engine/types";
import type { EngineClient } from "../engine/client";

export type Mode = "edit" | "mark" | "sign" | "forms" | "ocr";
export type Tool =
  | "pointer"
  | "hand"
  | "text"
  | "image"
  | "shape"
  | "ink"
  | "highlight"
  | "underline"
  | "strikeOut"
  | "note"
  | "link"
  | "redact"
  | "select";

export interface ObjectSelection {
  kind: "object";
  pageId: number;
  objectId: number;
}
export interface TextSelection {
  kind: "text";
  pageId: number;
  /** Indices into the glyph list of the page. */
  glyphs: number[];
}
export interface PageSelection {
  kind: "pages";
  pageIds: number[];
}
/** An image of the page content (not an object of the model), selected to be replaced. */
export interface ImageSelection {
  kind: "image";
  pageId: number;
  xobject: number;
  occurrence: number;
}
export type Selection = ObjectSelection | TextSelection | PageSelection | ImageSelection | null;

export type ZoomMode = "fit" | "width" | "manual";

export interface DocState {
  id: number;
  name: string;
  status: "opening" | "ready" | "error" | "password";
  error: EngineError | null;
  snapshot: Snapshot;
  /** Text layouts by page id and object id, merged from every engine answer. */
  layouts: Record<string, Record<string, TextLayout>>;
  /** Page content for the viewer; `version` is the engine's counter. */
  base: { version: number; bytes: Uint8Array } | null;
  /** Bytes of the file as the user chose it, for recovery and for the list of recent files. */
  file: { name: string; size: number; handle: FileSystemFileHandle | null } | null;
  /** The revision that was last saved to a file. */
  savedRevision: number;
  page: number;
  selection: Selection;
  mode: Mode;
  tool: Tool;
  zoomMode: ZoomMode;
  /** Pixels per page unit as last laid out (the viewer writes it). */
  zoom: number;
  /** Scroll position to restore when the tab is opened again. */
  scroll: number;
  showPages: boolean;
  showProps: boolean;
  /** Kind of the shape tool. */
  shapeKind: "square" | "circle";
  /** Field type of the form constructor, or `null` outside it. */
  fieldType: string | null;
  /** Boxes of recognised words are drawn over the scan. */
  ocrVisible: boolean;
  /** Marks and notes of the model are hidden on the pages. */
  showMarkup: boolean;
  /** Label of the running operation, or `null`. */
  busy: string | null;
  /** Notices of the engine that were not yet shown. */
  warnings: string[];
  dirtyName: boolean;
}

/** Engine-side companions of a document that must stay out of the reactive state. */
export interface DocRuntime {
  client: EngineClient;
  /** Images added in this session by registry index. */
  images: Map<number, ImageEntry>;
  /** Page bytes of merged source files by source index. */
  sources: Map<number, Uint8Array>;
  /** Glyphs of a page by page id, with the revision they were read at. */
  glyphs: Map<number, { revision: number; glyphs: import("../engine/types").Glyph[] }>;
  /** Placed images of a page with the revision they were read at. */
  placed: Map<number, { revision: number; images: import("../engine/types").PlacedImage[] }>;
}

export interface ImageEntry {
  bytes: Uint8Array;
  name: string;
  width: number;
  height: number;
  bitmap: ImageBitmap | null;
}

export type DialogState =
  | { name: "export" }
  | { name: "signature"; pageId: number; save?: number }
  | { name: "catalog"; filter?: string }
  | { name: "organize" }
  | { name: "file" }
  | { name: "help" }
  | { name: "search"; find?: string }
  | { name: "text"; pageId: number; objectId: number | null; x?: number; y?: number }
  | { name: "note"; pageId: number; objectId: number | null; x?: number; y?: number }
  | { name: "editLine"; pageId: number; objectId: number | null; x?: number; y?: number }
  | { name: "link"; pageId: number; objectId: number | null; rect?: import("../engine/types").Rect }
  | { name: "bookmarks" }
  | { name: "metadata" }
  | { name: "pageNumbers" }
  | { name: "watermark" }
  | { name: "merge"; files?: PendingFile[] }
  | { name: "split"; pages?: number[] }
  | { name: "rotate"; pages?: number[] }
  | { name: "flatten" }
  | { name: "compress" }
  | { name: "security" }
  | { name: "redact"; apply?: boolean }
  | { name: "ocr" }
  | { name: "imagesToPdf"; files?: PendingFile[] }
  | { name: "extractImages" }
  | { name: "compare" }
  | { name: "flows" }
  | { name: "scan" }
  | { name: "convert" }
  | { name: "fields" }
  | { name: "fieldList" }
  | { name: "replaceImage"; pageId: number; objectId?: number }
  | { name: "shape"; pageId: number; x: number; y: number }
  | { name: "recent" }
  | { name: "settings" }
  | { name: "print" }
  | { name: "pageInfo"; index: number }
  | { name: "password"; docId: number };

/** A file the user chose for a dialog that has not read it yet. */
export interface PendingFile {
  name: string;
  size: number;
  handle: FileSystemFileHandle | null;
  file: File;
}

export interface RecentFile {
  name: string;
  size: number;
  openedAt: number;
  /** Kept when the browser offers the File System Access API. */
  handle: FileSystemFileHandle | null;
}

export interface Settings {
  /** Keep recovery copies of edited documents in this browser; off until the user agrees. */
  recovery: boolean;
  /** Remember the names of recent files in this browser; off until the user agrees. */
  recent: boolean;
  language: "ru" | "en" | "ja";
}

export interface AppState {
  docs: DocState[];
  /** Id of the active document, or `null` when none is open. */
  active: number | null;
  theme: "light" | "dark";
  dialog: DialogState | null;
  /** Text of the transient notice. */
  toast: string | null;
  recent: RecentFile[];
  settings: Settings;
  /** A file is being read or the engine is starting. */
  opening: boolean;
}

export type Listener = (state: AppState, previous: AppState) => void;

export class Store {
  private state: AppState;
  private listeners = new Set<Listener>();

  constructor(initial: AppState) {
    this.state = initial;
  }

  get(): AppState {
    return this.state;
  }

  set(next: AppState | ((state: AppState) => AppState)): void {
    const previous = this.state;
    const value = typeof next === "function" ? next(previous) : next;
    if (value === previous) return;
    this.state = value;
    for (const listener of this.listeners) listener(value, previous);
  }

  subscribe(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}

export const runtimes = new Map<number, DocRuntime>();

export function runtimeOf(id: number): DocRuntime {
  const runtime = runtimes.get(id);
  if (!runtime) throw new Error(`no runtime for document ${id}`);
  return runtime;
}

export function docById(state: AppState, id: number): DocState | undefined {
  return state.docs.find((doc) => doc.id === id);
}

/** Replaces one document in the state, leaving the others as they are. */
export function patchDoc(state: AppState, id: number, patch: (doc: DocState) => DocState): AppState {
  let changed = false;
  const docs = state.docs.map((doc) => {
    if (doc.id !== id) return doc;
    const next = patch(doc);
    if (next !== doc) changed = true;
    return next;
  });
  return changed ? { ...state, docs } : state;
}

export function activeDoc(state: AppState): DocState | null {
  return state.active === null ? null : (docById(state, state.active) ?? null);
}

export function pagesOf(state: AppState): PageInfo[] {
  return activeDoc(state)?.snapshot.view.pages ?? [];
}

/** Objects of a page as the engine lists them. */
export function objectsOf(doc: DocState, pageId: number): import("../engine/types").Overlay[] {
  return doc.snapshot.view.objects[String(pageId)] ?? [];
}

export function selectedObject(doc: DocState): import("../engine/types").Overlay | null {
  const selection = doc.selection;
  if (!selection || selection.kind !== "object") return null;
  return objectsOf(doc, selection.pageId).find((object) => object.id === selection.objectId) ?? null;
}

export function formatBytes(size: number): string {
  if (size < 1024) return `${size} Б`;
  if (size < 1024 * 1024) return `${Math.max(1, Math.round(size / 1024))} КБ`;
  if (size < 100 * 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1).replace(".", ",")} МБ`;
  return `${Math.round(size / (1024 * 1024))} МБ`;
}

export function pageCountLabel(count: number): string {
  const mod10 = count % 10;
  const mod100 = count % 100;
  const word = mod10 === 1 && mod100 !== 11 ? "страница" : mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14) ? "страницы" : "страниц";
  return `${count} ${word}`;
}
