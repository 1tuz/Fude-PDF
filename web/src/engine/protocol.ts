// Messages between the interface and the engine worker. JSON values travel as
// objects; file bytes travel as transferred `ArrayBuffer`s so nothing is copied twice.
import type { EngineError } from "./types";

export type Method =
  | "open"
  | "apply"
  | "undo"
  | "redo"
  | "view"
  | "log"
  | "pageText"
  | "text"
  | "export"
  | "original"
  | "baseBytes"
  | "addSource"
  | "sourceBytes"
  | "insertPages"
  | "addImage"
  | "listImages"
  | "imageBytes"
  | "pageImages"
  | "replaceImage"
  | "compareWith"
  | "runFlow"
  | "generate"
  | "layoutText"
  | "toDocx"
  | "toXlsx"
  | "links"
  | "fontMetrics"
  | "documentToPdf"
  | "imagesToPdf";

export interface Request {
  id: number;
  method: Method;
  /** Method arguments; `ArrayBuffer` fields are transferred. */
  payload: unknown;
}

export interface ResponseOk {
  id: number;
  ok: true;
  value: unknown;
  /** Binary result, transferred back. */
  bytes?: ArrayBuffer;
}

export interface ResponseError {
  id: number;
  ok: false;
  error: EngineError;
}

export type Response = ResponseOk | ResponseError;
