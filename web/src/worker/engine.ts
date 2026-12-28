// The engine worker: one Rust `Engine` per worker, so one document per tab and a
// terminated worker frees all its memory. Files, passwords and results stay between
// this worker and the interface; nothing here touches the network or storage.
import init, { Engine, ImagePdf, documentToPdf, fontMetrics } from "../wasm/fude.js";
import type { Method, Request, Response } from "../engine/protocol";
import { isEngineError, type EngineError, type Operation } from "../engine/types";

let ready: Promise<void> | null = null;

function ensureReady(): Promise<void> {
  if (!ready) {
    ready = init().then(() => undefined);
  }
  return ready;
}

/** The error of a failed call: `{"code","message"}` from Rust, or a crash of the module. */
function errorOf(reason: unknown): EngineError {
  if (isEngineError(reason)) return reason;
  if (typeof reason === "string") {
    try {
      const parsed: unknown = JSON.parse(reason);
      if (isEngineError(parsed)) return parsed;
    } catch {
      // not JSON
    }
    return { code: "internal", message: "Движок сообщил об ошибке. Попробуйте ещё раз" };
  }
  if (reason instanceof Error) {
    // Rust panics arrive as `RuntimeError: unreachable` through the panic hook.
    return { code: "internal", message: "Внутренняя ошибка движка. Документ не изменён" };
  }
  return { code: "internal", message: "Неизвестная ошибка" };
}

function copy(bytes: Uint8Array): ArrayBuffer {
  const buffer = new ArrayBuffer(bytes.byteLength);
  new Uint8Array(buffer).set(bytes);
  return buffer;
}

const parse = (text: string): unknown => JSON.parse(text);
const bytesOf = (value: unknown): Uint8Array => new Uint8Array(value as ArrayBuffer);

/** The engine names the state after a command `view`; the client calls it `snapshot`. */
function answer(value: unknown): unknown {
  if (value && typeof value === "object" && "view" in (value as object)) {
    const { view, ...rest } = value as Record<string, unknown>;
    return { ...rest, snapshot: view };
  }
  return value;
}

interface Outcome {
  value: unknown;
  bytes?: ArrayBuffer;
}

function handle(engine: Engine, method: Method, payload: any): Outcome {
  switch (method) {
    case "view":
      return { value: parse(engine.view()) };
    case "fontMetrics":
      return { value: parse(fontMetrics()) };
    case "log":
      return { value: parse(engine.log()) as Operation[] };
    case "apply":
      return { value: answer(parse(engine.apply(JSON.stringify(payload.operation)))) };
    case "undo":
      return { value: answer(parse(engine.undo())) };
    case "redo":
      return { value: answer(parse(engine.redo())) };
    case "pageText":
      return { value: parse(engine.pageText(payload.pageId)) };
    case "text":
      return { value: parse(engine.text()) };
    case "layoutText":
      return { value: parse(engine.layoutText(JSON.stringify(payload.style), payload.boxWidth)) };
    case "export": {
      const bytes = copy(engine.export(JSON.stringify(payload.options)));
      return { value: { report: parse(engine.lastExport()) }, bytes };
    }
    case "original":
      return { value: null, bytes: copy(engine.original()) };
    case "baseBytes": {
      const bytes = engine.baseBytes();
      const snapshot = parse(engine.view()) as { base: { version: number } };
      return { value: { version: snapshot.base.version, snapshot }, bytes: copy(bytes) };
    }
    case "addSource":
      return { value: parse(engine.addSource(bytesOf(payload.bytes), payload.password ?? undefined)) };
    case "sourceBytes":
      return { value: payload.source, bytes: copy(engine.sourceBytes(payload.source)) };
    case "insertPages":
      return { value: answer(parse(engine.insertPages(payload.source, payload.before ?? undefined, payload.indices))) };
    case "addImage":
      return { value: engine.addImage(bytesOf(payload.bytes)) };
    case "listImages":
      return { value: parse(engine.listImages(payload.pageId)) };
    case "imageBytes":
      return { value: { pageId: payload.pageId, index: payload.index }, bytes: copy(engine.imageBytes(payload.pageId, payload.index)) };
    case "pageImages":
      return { value: parse(engine.pageImages(payload.pageId)) };
    case "replaceImage":
      return { value: answer(parse(engine.replaceImage(payload.pageId, payload.xobject, payload.occurrence, payload.src))) };
    case "compareWith":
      return { value: parse(engine.compareWith(bytesOf(payload.bytes), payload.password ?? undefined)) };
    case "runFlow":
      return { value: answer(parse(engine.runFlow(JSON.stringify(payload.flow)))) };
    case "generate":
      return { value: answer(parse(engine.generate(payload.kind, JSON.stringify(payload.spec), payload.pages ?? []))) };
    case "toDocx":
      return { value: null, bytes: copy(engine.toDocx(payload.title ?? undefined)) };
    case "toXlsx":
      return { value: null, bytes: copy(engine.toXlsx()) };
    case "links":
      return { value: parse(engine.links(payload.pageId)) };
    case "open":
    default:
      throw new Error(`unknown method ${String(method)}`);
  }
}

let engine: Engine | null = null;

// The file runs as a module worker; these are the members of its global scope.
const scope = self as unknown as {
  onmessage: ((event: MessageEvent<Request>) => void) | null;
  postMessage(message: unknown, transfer?: Transferable[]): void;
};

scope.onmessage = async (event: MessageEvent<Request>) => {
  const request = event.data;
  const transfer: ArrayBuffer[] = [];
  try {
    await ensureReady();
    let outcome: Outcome;
    if (request.method === "documentToPdf") {
      const payload = request.payload as { bytes: ArrayBuffer; format: string };
      outcome = { value: null, bytes: copy(documentToPdf(bytesOf(payload.bytes), payload.format)) };
    } else if (request.method === "imagesToPdf") {
      // No document is needed: the images become a new file in this worker.
      const payload = request.payload as { images: ArrayBuffer[]; size: string; margin: number };
      const book = new ImagePdf();
      for (const image of payload.images) book.push(new Uint8Array(image));
      outcome = { value: null, bytes: copy(book.build(payload.size, payload.margin)) };
    } else if (request.method === "open") {
      const payload = request.payload as { bytes: ArrayBuffer; password?: string };
      const opened = Engine.open(bytesOf(payload.bytes), payload.password ?? undefined);
      engine = opened;
      outcome = { value: parse(opened.view()) };
    } else {
      if (!engine) throw '{"code":"noDocument","message":"Документ не открыт"}';
      outcome = handle(engine, request.method, request.payload);
    }
    if (outcome.bytes) transfer.push(outcome.bytes);
    scope.postMessage({ id: request.id, ok: true, value: outcome.value, bytes: outcome.bytes } satisfies Response, transfer);
  } catch (reason) {
    scope.postMessage({ id: request.id, ok: false, error: errorOf(reason) } satisfies Response);
  }
};
