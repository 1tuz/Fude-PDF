// Types of the JSON the Rust engine returns and accepts. Every field here mirrors a
// struct in `fude-core` or `fude-pdf`; names are camelCase on both sides.

export type PageId = number;

export interface PageInfo {
  id: PageId;
  /** CropBox size in user units, before rotation. */
  width: number;
  height: number;
  /** 0, 90, 180 or 270: the page is shown turned clockwise. */
  rotation: number;
}

export type FontName = "manrope" | "prata";
export type Align = "left" | "center" | "right";
export type FaceName = "manrope" | "manropeBold" | "prata";

export interface TextStyle {
  text: string;
  font?: FontName;
  size: number;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  strike?: boolean;
  align?: Align;
  /** Extra tracking in user units. */
  tracking?: number;
  /** Line height as a fraction of the font size (default 1.3). */
  lineHeight?: number;
}

/** Handwriting (`lines` in pad units, `width` the pen width) or a typed name. */
export interface DrawnInk {
  lines: number[][][];
  width: number;
}
export interface TypedInk {
  name: string;
}
export type Ink = DrawnInk | TypedInk;

export interface Drawing {
  lines: number[][][];
  width: number;
}

export interface ShapeStyle {
  /** `#rrggbb` or `none`. */
  fill?: string;
  stroke?: string;
  strokeWidth?: number;
}

export interface LinkTarget {
  url?: string;
  /** 1-based page number inside this document. */
  page?: number;
}

export type ObjectKind =
  | "text"
  | "signature"
  | "image"
  | "square"
  | "circle"
  | "highlight"
  | "underline"
  | "strikeOut"
  | "ink"
  | "note"
  | "link";

/** An object on a page in page space: origin top-left of the CropBox, y down, user units. */
export interface Overlay {
  id: number;
  kind: ObjectKind;
  x: number;
  y: number;
  w: number;
  h: number;
  /** `#rrggbb`, default `#142947`. */
  color?: string;
  /** 0–100. */
  opacity?: number;
  /** Degrees clockwise around the centre of the box. */
  angle?: number;
  label?: string;
  // kind "text"
  text?: string;
  font?: FontName;
  size?: number;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  strike?: boolean;
  align?: Align;
  tracking?: number;
  lineHeight?: number;
  // kind "signature"
  lines?: number[][][];
  width?: number;
  name?: string;
  // kind "image"
  src?: number;
  // kind "square" | "circle"
  fill?: string;
  stroke?: string;
  strokeWidth?: number;
  // kind "link"
  url?: string;
  page?: number;
}

export function textStyle(object: Overlay): TextStyle {
  return {
    text: object.text ?? "",
    font: object.font ?? "manrope",
    size: object.size ?? 12,
    bold: !!object.bold,
    italic: !!object.italic,
    underline: !!object.underline,
    strike: !!object.strike,
    align: object.align ?? "left",
    tracking: object.tracking ?? 0,
    lineHeight: object.lineHeight ?? 1.3,
  };
}

export type FieldType = "text" | "checkbox" | "radio" | "combobox" | "list";

export interface Field {
  name: string;
  type: FieldType;
  x: number;
  y: number;
  w: number;
  h: number;
  value?: string;
  options?: string[];
  export?: string;
  multiline?: boolean;
}

export interface Metadata {
  title?: string | null;
  author?: string | null;
  subject?: string | null;
  keywords?: string | null;
  /** ISO 8601. */
  created?: string | null;
  modified?: string | null;
}

export interface Bookmark {
  title: string;
  pageId: PageId;
  /** 0 = top level. */
  level: number;
}

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface OcrWord {
  text: string;
  x: number;
  y: number;
  w: number;
  h: number;
  /** 0–100 estimate. */
  confidence: number;
}

export interface OcrLayer {
  language: string;
  words: OcrWord[];
  confidence: number;
}

export interface CoreView {
  revision: number;
  canUndo: boolean;
  canRedo: boolean;
  pages: PageInfo[];
  /** Objects by page id (string keys: the map comes from Rust). */
  objects: Record<string, Overlay[]>;
  /** `(page id, field)` pairs in page order. */
  fields: [PageId, Field][];
  /** Mean OCR confidence by page id. */
  ocr: Record<string, number>;
  metadata: Metadata;
  bookmarks: Bookmark[];
}

export interface Flags {
  encrypted: boolean;
  openedWithPassword: boolean;
  printAllowed: boolean;
  copyAllowed: boolean;
  modifyAllowed: boolean;
  annotateAllowed: boolean;
  signed: boolean;
  xfa: boolean;
  hasForms: boolean;
  formFields: number;
  pages: number;
  pdfVersion: string;
}

export interface OutlineItem {
  title: string;
  level: number;
  /** 0-based page index; `null` when the target does not resolve. */
  page: number | null;
}

/** Where the viewer finds the pixels of a page. */
export interface RenderInfo {
  id: PageId;
  /** 0 = the base copy; `n` = source file `n - 1`. */
  doc: number;
  /** 0-based page index in that document. */
  index: number;
  /** Points per page unit. */
  unit: number;
  /** `[x y w h]` from the top-left of that page, in page units. */
  crop: [number, number, number, number];
}

export interface LaidGlyph {
  id: number;
  /** In em units. */
  advance: number;
  face: FaceName;
}
export interface LaidLine {
  glyphs: LaidGlyph[];
  text: string;
  width: number;
}
export interface TextLayout {
  lines: LaidLine[];
  lineHeight: number;
  /** Baseline of the first line from the top of the box. */
  firstBaseline: number;
  width: number;
  height: number;
}

/** One character as the page draws it, in page space. */
export interface Glyph {
  ch: string;
  x: number;
  right: number;
  top: number;
  /** Page-space y of the baseline. */
  bottom: number;
  size: number;
  fill?: [number, number, number];
  /** Invisible text (OCR layer). */
  hidden: boolean;
  bold: boolean;
  italic: boolean;
  font: string;
}

export interface Change {
  revision: number;
  pages: PageId[];
  structure: boolean;
  metadata: boolean;
  created: number[];
}

/** Everything the interface needs after a command. */
export interface Snapshot {
  view: CoreView;
  flags: Flags;
  outline: OutlineItem[];
  ocrPages: PageId[];
  warnings: string[];
  base: { version: number; dirty: boolean };
  render: RenderInfo[];
  /** Text layouts by page id and object id; only for pages the command touched. */
  layouts?: Record<string, Record<string, TextLayout>>;
}

export interface Check {
  name: string;
  ok: boolean;
  detail: string;
}
export interface CompressReport {
  before: number;
  after: number;
  images: number;
  resized: number;
}
export interface ExportReport {
  pages: number;
  originalLen: number;
  exportedLen: number;
  checks: Check[];
  warnings: string[];
  compressed: CompressReport | null;
}

export interface ExportOptions {
  pdfa?: boolean;
  /** ISO date for `/ModDate`. */
  now?: string;
  skipVerify?: boolean;
  /** 32+ random bytes; generated when missing. */
  entropy?: number[];
}

export interface PlacedImage {
  xobject: number;
  occurrence: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface ExtractedImageInfo {
  name: string;
  width: number;
  height: number;
  mime: string;
  converted: boolean;
}

export interface ComparisonChange {
  /** `added`, `removed`, `modified`, `images`, `pageAdded` or `pageRemoved`. */
  kind: string;
  pageA: number | null;
  pageB: number | null;
  before: string;
  after: string;
  rectsA: Rect[];
  rectsB: Rect[];
}
export interface Comparison {
  pagesA: number;
  pagesB: number;
  changes: ComparisonChange[];
  same: boolean;
}

export interface LinkInfo {
  id: number;
  x: number;
  y: number;
  w: number;
  h: number;
  url: string | null;
  page: number | null;
}

export interface FontMetrics {
  ascent: number;
  descent: number;
  unitsPerEm: number;
}

export interface Security {
  user?: string | null;
  owner?: string | null;
  permissions?: number;
}

export interface TextEdit {
  region: Rect;
  replacement?: Overlay | null;
  continuation: { pageId: PageId; object: Overlay }[];
}

export interface ImportedPage {
  sourceIndex: number;
  width: number;
  height: number;
  rotation: number;
  objects?: Overlay[];
  fields?: Field[];
}

export type Axis = "vertical" | "horizontal";

/** A command as the engine serialises it: `{op, args}`. */
export type Operation =
  | { op: "rotatePages"; args: { pageIds: PageId[]; degrees: number } }
  | { op: "movePages"; args: { pageIds: PageId[]; before?: PageId | null } }
  | { op: "deletePages"; args: { pageIds: PageId[] } }
  | { op: "duplicatePages"; args: { pageIds: PageId[] } }
  | { op: "insertPages"; args: { source: number; before?: PageId | null; pages: ImportedPage[] } }
  | { op: "splitPage"; args: { pageId: PageId; axis: Axis; at: number } }
  | { op: "addObjects"; args: { pageId: PageId; objects: Overlay[] } }
  | { op: "updateObject"; args: { pageId: PageId; object: Overlay } }
  | { op: "removeObjects"; args: { pageId: PageId; ids: number[] } }
  | { op: "clearObjects"; args: { pageIds: PageId[]; kinds?: string[] | null } }
  | { op: "setMetadata"; args: { metadata: Metadata } }
  | { op: "setOcr"; args: { pageId: PageId; layer: OcrLayer } }
  | { op: "removeOcr"; args: { pageIds: PageId[] } }
  | { op: "addFields"; args: { pageId: PageId; fields: Field[] } }
  | { op: "setFieldValue"; args: { name: string; value: string; export?: string | null } }
  | { op: "removeFields"; args: { names: string[] } }
  | { op: "setBookmarks"; args: { items: Bookmark[] } }
  | { op: "redact"; args: { regions: { pageId: PageId; rects: Rect[] }[] } }
  | { op: "replaceText"; args: { pageId: PageId; edits: TextEdit[] } }
  | { op: "flatten"; args: { pageIds: PageId[]; fields: boolean; annotations: boolean } }
  | { op: "compress"; args: { quality: number; maxDpi: number } }
  | { op: "setSecurity"; args: { security: Security } }
  | {
      op: "replaceImage";
      args: { pageId: PageId; xobject: number; occurrence: number; src: number };
    };

export interface FlowStep {
  op: string;
  args?: Record<string, unknown>;
}
export interface Flow {
  schema: number;
  name: string;
  steps: FlowStep[];
}

export interface EngineError {
  code: string;
  message: string;
}

export function isEngineError(value: unknown): value is EngineError {
  return !!value && typeof value === "object" && typeof (value as EngineError).code === "string" && typeof (value as EngineError).message === "string";
}
