// Promise interface to the engine worker. One client is one open document.
//
// A long call can be cancelled by terminating the worker; the client then reopens the
// original bytes in a new worker and replays the command log, so the document returns
// to the state before the cancelled call without keeping anything on disk.
import type { Method, Request, Response, ResponseOk } from "./protocol";
import {
  isEngineError,
  type Change,
  type Comparison,
  type EngineError,
  type ExportOptions,
  type ExportReport,
  type ExtractedImageInfo,
  type Flow,
  type FontMetrics,
  type Glyph,
  type LinkInfo,
  type Operation,
  type Overlay,
  type PageInfo,
  type PlacedImage,
  type Snapshot,
  type TextLayout,
  type TextStyle,
} from "./types";

export interface Applied {
  change: Change;
  snapshot: Snapshot;
}

export interface PageSource {
  source: number;
  pages: { width: number; height: number; rotation: number }[];
}

export interface FileResult<T> {
  value: T;
  bytes: Uint8Array;
}

export function engineError(code: string, message: string): EngineError {
  return { code, message };
}

/** The engine sends text layouts next to the state; the state carries them from here on. */
function withLayouts<T extends { snapshot: Snapshot; layouts?: Snapshot["layouts"] }>(answer: T): T {
  return answer.layouts ? { ...answer, snapshot: { ...answer.snapshot, layouts: answer.layouts } } : answer;
}

const cancelled = (): EngineError => ({ code: "cancelled", message: "Операция отменена" });

function entropy(): number[] {
  return Array.from(crypto.getRandomValues(new Uint8Array(32)));
}

function bufferOf(bytes: Uint8Array): ArrayBuffer {
  return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
}

export class EngineClient {
  private worker: Worker | null = null;
  private nextId = 1;
  private pending = new Map<number, { resolve: (response: ResponseOk) => void; reject: (error: EngineError) => void }>();
  private original: { bytes: Uint8Array; password?: string } | null = null;
  private broken = false;
  /** Commands the engine has applied, in order: what a recovery replays. */
  private log: Operation[] = [];
  private redoStack: Operation[] = [];
  /** Files added for inserting pages, by engine index; restored before the log is replayed. */
  private sources: { bytes: Uint8Array; password?: string }[] = [];
  private images: Uint8Array[] = [];
  /** Called when the worker died unexpectedly, before the next call recovers it. */
  onCrash: (() => void) | null = null;

  private createWorker: () => Worker;

  constructor(createWorker: () => Worker = defaultWorker) { this.createWorker = createWorker; }

  private spawn(): Worker {
    const worker = this.createWorker();
    worker.onmessage = (event: MessageEvent<Response>) => {
      const response = event.data;
      const waiting = this.pending.get(response.id);
      if (!waiting) return;
      this.pending.delete(response.id);
      if (response.ok) waiting.resolve(response);
      else waiting.reject(response.error);
    };
    worker.onerror = (event) => {
      event.preventDefault();
      this.fail(engineError("crashed", "Движок остановился. Документ будет восстановлен из исходника"));
    };
    return worker;
  }

  private fail(error: EngineError): void {
    this.worker?.terminate();
    this.worker = null;
    this.broken = this.original !== null;
    const waiting = Array.from(this.pending.values());
    this.pending.clear();
    for (const item of waiting) item.reject(error);
    if (error.code !== "cancelled" && this.broken) this.onCrash?.();
  }

  /** Sends one request and returns the whole answer (`value`, plus `bytes` when there are any). */
  private raw(method: Method, payload: unknown = null, transfer: ArrayBuffer[] = []): Promise<ResponseOk> {
    return new Promise<ResponseOk>((resolve, reject) => {
      if (!this.worker) {
        reject(engineError("noEngine", "Движок не запущен"));
        return;
      }
      const id = this.nextId++;
      this.pending.set(id, { resolve, reject });
      this.worker.postMessage({ id, method, payload }, transfer);
    });
  }

  /** Opens the document again and replays the log; used after a cancelled or crashed call. */
  private async recover(): Promise<void> {
    if (!this.original) throw engineError("noDocument", "Документ не открыт");
    const { bytes, password } = this.original;
    this.worker = this.spawn();
    this.broken = false;
    const buffer = bufferOf(bytes);
    await this.raw("open", { bytes: buffer, password }, [buffer]);
    await this.restoreSources();
    for (const image of this.images) {
      const buffer = bufferOf(image);
      await this.raw("addImage", { bytes: buffer }, [buffer]);
    }
    for (const operation of this.log) {
      await this.raw("apply", { operation });
    }
  }

  /** Gives the new engine the files that inserted pages came from, in their old order. */
  private async restoreSources(): Promise<void> {
    for (const source of this.sources) {
      const buffer = bufferOf(source.bytes);
      await this.raw("addSource", { bytes: buffer, password: source.password }, [buffer]);
    }
  }

  /** The files kept for inserted pages, for a recovery copy (passwords are not included). */
  sourcesForRecovery(): { bytes: Uint8Array; needsPassword: boolean }[] {
    return this.sources.map((source) => ({ bytes: source.bytes, needsPassword: !!source.password }));
  }

  /** Sends a request after making sure the engine is alive, and returns its `value`. */
  private async call<T = unknown>(method: Method, payload: unknown = null, transfer: ArrayBuffer[] = []): Promise<T> {
    if (this.broken || !this.worker) await this.recover();
    return (await this.raw(method, payload, transfer)).value as T;
  }

  private async bytes(method: Method, payload: unknown = null, transfer: ArrayBuffer[] = []): Promise<ResponseOk> {
    if (this.broken || !this.worker) await this.recover();
    return this.raw(method, payload, transfer);
  }

  /** The commands the engine has applied, in order. */
  get commands(): Operation[] {
    return this.log.slice();
  }

  /** Whether the file was opened with a password (it is kept in memory only). */
  get hasPassword(): boolean {
    return !!this.original?.password;
  }

  /** Stops the current call and every later one until the next request; the next request recovers. */
  cancel(): void {
    if (this.pending.size > 0) this.fail(cancelled());
  }

  get busy(): boolean {
    return this.pending.size > 0;
  }

  dispose(): void {
    this.original = null;
    this.broken = false;
    this.log = [];
    this.redoStack = [];
    this.sources = [];
    this.images = [];
    this.fail(cancelled());
  }

  // ----- document ---------------------------------------------------------------------

  async open(bytes: Uint8Array, password?: string): Promise<Snapshot> {
    this.dispose();
    this.original = { bytes: bytes.slice(), password };
    this.log = [];
    this.redoStack = [];
    this.sources = [];
    this.worker = this.spawn();
    this.broken = false;
    const buffer = bufferOf(this.original.bytes);
    return (await this.raw("open", { bytes: buffer, password }, [buffer])).value as Snapshot;
  }

  async view(): Promise<Snapshot> {
    return this.call<Snapshot>("view");
  }

  async apply(operation: Operation): Promise<Applied> {
    const result = await this.call<Applied & { layouts?: Snapshot["layouts"] }>("apply", { operation });
    this.log.push(operation);
    this.redoStack = [];
    return withLayouts(result);
  }

  async undo(): Promise<{ undone: boolean; snapshot: Snapshot }> {
    const result = await this.call<{ undone: boolean; snapshot: Snapshot; layouts?: Snapshot["layouts"] }>("undo");
    if (result.undone) {
      const operation = this.log.pop();
      if (operation) this.redoStack.push(operation);
    }
    return withLayouts(result);
  }

  async redo(): Promise<{ redone: boolean; snapshot: Snapshot }> {
    const result = await this.call<{ redone: boolean; snapshot: Snapshot; layouts?: Snapshot["layouts"] }>("redo");
    if (result.redone) {
      const operation = this.redoStack.pop();
      if (operation) this.log.push(operation);
    }
    return withLayouts(result);
  }

  /** Re-reads the log after a command the engine expanded itself. */
  private async sync(): Promise<void> {
    this.log = await this.call<Operation[]>("log");
    this.redoStack = [];
  }

  async pageText(pageId: number): Promise<Glyph[]> {
    return this.call<Glyph[]>("pageText", { pageId });
  }

  async text(): Promise<string[]> {
    return this.call<string[]>("text");
  }

  async layoutText(style: TextStyle, boxWidth: number): Promise<TextLayout> {
    return this.call<TextLayout>("layoutText", { style, boxWidth });
  }

  async export(options: ExportOptions = {}): Promise<FileResult<ExportReport>> {
    const result = await this.bytes("export", { options: { ...options, entropy: options.entropy ?? entropy() } });
    return { value: (result.value as { report: ExportReport }).report, bytes: new Uint8Array(result.bytes ?? new ArrayBuffer(0)) };
  }

  async originalBytes(): Promise<Uint8Array> {
    const result = await this.bytes("original");
    return new Uint8Array(result.bytes ?? new ArrayBuffer(0));
  }

  /** Page content for the viewer; a new copy only when the engine reports the old one stale. */
  async baseBytes(): Promise<FileResult<{ version: number; snapshot: Snapshot }>> {
    const result = await this.bytes("baseBytes");
    return { value: result.value as { version: number; snapshot: Snapshot }, bytes: new Uint8Array(result.bytes ?? new ArrayBuffer(0)) };
  }

  /** Opens a second file for inserting pages; the bytes stay for recovery and for the viewer. */
  async addSource(bytes: Uint8Array, password?: string): Promise<PageSource> {
    const kept = bytes.slice();
    const buffer = bufferOf(kept);
    const result = await this.call<PageSource>("addSource", { bytes: buffer, password }, [buffer]);
    this.sources.push({ bytes: kept, password });
    return result;
  }

  /** Bytes of a file added with `addSource`, as kept for the viewer. */
  keptSource(source: number): Uint8Array | null {
    return this.sources[source]?.bytes ?? null;
  }

  async sourceBytes(source: number): Promise<Uint8Array> {
    const result = await this.bytes("sourceBytes", { source });
    return new Uint8Array(result.bytes ?? new ArrayBuffer(0));
  }

  async insertPages(source: number, before: number | null, indices: number[]): Promise<Applied> {
    const result = withLayouts(await this.call<Applied & { layouts?: Snapshot["layouts"] }>("insertPages", { source, before, indices }));
    await this.sync();
    return result;
  }

  async replaceImage(pageId: number, xobject: number, occurrence: number, src: number): Promise<Applied> {
    const result = withLayouts(await this.call<Applied & { layouts?: Snapshot["layouts"] }>("replaceImage", { pageId, xobject, occurrence, src }));
    await this.sync();
    return result;
  }

  async addImage(bytes: Uint8Array): Promise<number> {
    const kept = bytes.slice();
    const buffer = bufferOf(kept);
    const index = await this.call<number>("addImage", { bytes: buffer }, [buffer]);
    this.images[index] = kept;
    return index;
  }

  async listImages(pageId: number): Promise<{ images: ExtractedImageInfo[]; skipped: number }> {
    return this.call("listImages", { pageId });
  }

  async imageBytes(pageId: number, index: number): Promise<Uint8Array> {
    const result = await this.bytes("imageBytes", { pageId, index });
    return new Uint8Array(result.bytes ?? new ArrayBuffer(0));
  }

  async pageImages(pageId: number): Promise<PlacedImage[]> {
    return this.call<PlacedImage[]>("pageImages", { pageId });
  }

  async compareWith(bytes: Uint8Array, password?: string): Promise<Comparison> {
    const buffer = bufferOf(bytes);
    return this.call<Comparison>("compareWith", { bytes: buffer, password }, [buffer]);
  }

  async runFlow(flow: Flow): Promise<FlowResult> {
    const result = withLayouts(await this.call<FlowResult & { layouts?: Snapshot["layouts"] }>("runFlow", { flow }));
    if (result.done > 0) await this.sync();
    return result;
  }

  /** Page numbers or a watermark on the given pages (every page when `pages` is empty). */
  async generate(kind: "pageNumbers" | "watermark", spec: unknown, pages: number[] = []): Promise<{ applied: number; snapshot: Snapshot }> {
    const result = withLayouts(await this.call<{ applied: number; snapshot: Snapshot; layouts?: Snapshot["layouts"] }>("generate", { kind, spec, pages }));
    await this.sync();
    return result;
  }

  async toDocx(title?: string): Promise<Uint8Array> {
    const result = await this.bytes("toDocx", { title });
    return new Uint8Array(result.bytes ?? new ArrayBuffer(0));
  }

  async toXlsx(): Promise<Uint8Array> {
    const result = await this.bytes("toXlsx");
    return new Uint8Array(result.bytes ?? new ArrayBuffer(0));
  }

  async links(pageId: number): Promise<LinkInfo[]> {
    return (await this.call<{ links: LinkInfo[] }>("links", { pageId })).links;
  }

  /** Ascent, descent and units per em of the embedded fonts. */
  async metrics(): Promise<Record<string, FontMetrics>> {
    return this.call<Record<string, FontMetrics>>("fontMetrics");
  }
}

export interface FlowResult {
  done: number;
  total: number;
  error: { step: number; op: string; code: string; message: string } | null;
  snapshot: Snapshot;
}

function defaultWorker(): Worker {
  return new Worker(new URL("../worker/engine.ts", import.meta.url), { type: "module" });
}

/**
 * A new PDF with one image per page, written by the engine in a short-lived worker.
 * `size` is `fit` (each page as large as its image), `a4` or `letter`; `margin` in points.
 */
export async function createImagesPdf(images: Uint8Array[], size: "fit" | "a4" | "letter" = "fit", margin = 0): Promise<Uint8Array> {
  if (!images.length) throw engineError("badArgument", "Нет изображений для документа");
  const buffers = images.map((bytes) => bufferOf(bytes));
  return convertToPdf({ id: 1, method: "imagesToPdf", payload: { images: buffers, size, margin } }, buffers);
}

export function importDocument(data: Uint8Array, format: string): Promise<Uint8Array> {
  const bytes = bufferOf(data);
  return convertToPdf({ id: 1, method: "documentToPdf", payload: { bytes, format } }, [bytes]);
}

async function convertToPdf(request: Request, buffers: ArrayBuffer[]): Promise<Uint8Array> {
  const worker = defaultWorker();
  try {
    return await new Promise<Uint8Array>((resolve, reject) => {
      worker.onmessage = (event: MessageEvent<Response>) => {
        const response = event.data;
        if (response.ok) resolve(new Uint8Array(response.bytes ?? new ArrayBuffer(0)));
        else reject(response.error);
      };
      worker.onerror = (event) => {
        event.preventDefault();
        reject(engineError("crashed", "Движок остановился"));
      };
      worker.postMessage(request, buffers);
    });
  } finally {
    worker.terminate();
  }
}

export { isEngineError };
export type { PageInfo, Overlay };
