// Types of the module wasm-bindgen generates into `src/wasm/` by `scripts/build-wasm.mjs`.
// Method arguments and results are JSON strings and bytes; see `engine/types.ts`.
declare module "*/wasm/fude.js" {
  const init: () => Promise<unknown>;
  export default init;
  export function documentToPdf(bytes: Uint8Array, format: string): Uint8Array;
  export function fontMetrics(): string;
  export class Engine {
    static open(bytes: Uint8Array, password?: string): Engine;
    apply(operation: string): string;
    undo(): string;
    redo(): string;
    view(): string;
    log(): string;
    pageText(pageId: number): string;
    text(): string;
    export(options: string): Uint8Array;
    lastExport(): string;
    original(): Uint8Array;
    baseBytes(): Uint8Array;
    addSource(bytes: Uint8Array, password?: string): string;
    sourceBytes(source: number): Uint8Array;
    insertPages(source: number, before: number | undefined, indices: number[]): string;
    addImage(bytes: Uint8Array): number;
    listImages(pageId: number): string;
    imageBytes(pageId: number, index: number): Uint8Array;
    pageImages(pageId: number): string;
    replaceImage(pageId: number, xobject: number, occurrence: number, src: number): string;
    compareWith(bytes: Uint8Array, password?: string): string;
    runFlow(flow: string): string;
    generate(kind: string, spec: string, pages: number[]): string;
    layoutText(style: string, boxWidth: number): string;
    toDocx(title: string | undefined): Uint8Array;
    toXlsx(): Uint8Array;
    links(pageId: number): string;
    imagesToPdf(request: string): Uint8Array;
    layout(style: string, boxWidth: number): string;
  }
  export class ImagePdf {
    constructor();
    push(bytes: Uint8Array): number;
    len(): number;
    build(size: string, margin: number): Uint8Array;
  }
}
