// Small helpers for building the interface: the shell is rendered as HTML strings
// (escaped) with `data-action` attributes dispatched by one click handler, the same way
// the mockup works.
import icons from "./icons.json";

type Attrs = Record<string, string | number | boolean | null | undefined>;

export function esc(value: unknown): string {
  return String(value ?? "").replace(/[&<>"']/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[ch] as string);
}

/** Tagged template: interpolations are escaped, so user text can never become markup. */
export function html(strings: TemplateStringsArray, ...values: unknown[]): string {
  return strings.reduce((out, part, index) => out + part + (index < values.length ? esc(values[index]) : ""), "");
}

export function raw(value: unknown): { __raw: string } {
  return { __raw: String(value ?? "") };
}

/** Like `html`, but `raw(...)` values pass through untouched. */
export function markup(strings: TemplateStringsArray, ...values: unknown[]): string {
  return strings.reduce((out, part, index) => {
    if (index >= values.length) return out + part;
    const value = values[index];
    return out + part + (value && typeof value === "object" && "__raw" in value ? (value as { __raw: string }).__raw : esc(value));
  }, "");
}

export function icon(name: string, size = 20): string {
  const body = (icons as Record<string, string>)[name];
  if (body === undefined) throw new Error(`unknown icon ${name}`);
  return `<svg aria-hidden="true" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`;
}

export const hasIcon = (name: string): boolean => name in icons;

/** `<button data-action="…">` with an icon and optional text. */
export function button(action: string, iconName: string | null, title: string, extra = "", className = "", label = ""): string {
  return `<button type="button" data-action="${esc(action)}" title="${esc(title)}" aria-label="${esc(title)}" class="${className}" ${extra}>${iconName ? icon(iconName) : ""}${esc(label)}</button>`;
}

export const separator = '<span class="line" aria-hidden="true"></span>';
export const filler = '<div class="fill"></div>';

export function el<K extends keyof HTMLElementTagNameMap>(tag: K, attrs: Attrs = {}, children: (Node | string | null | undefined)[] = []): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === null || value === undefined || value === false) continue;
    if (key === "class") node.className = String(value);
    else if (key === "text") node.textContent = String(value);
    else if (value === true) node.setAttribute(key, "");
    else node.setAttribute(key, String(value));
  }
  for (const child of children) {
    if (child === null || child === undefined) continue;
    node.append(typeof child === "string" ? document.createTextNode(child) : child);
  }
  return node;
}

export function byId<T extends HTMLElement = HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) throw new Error(`#${id} is missing`);
  return node as T;
}

export function qs<T extends Element = Element>(root: ParentNode, selector: string): T | null {
  return root.querySelector<T>(selector);
}

export function fileBase(name: string): string {
  return name.replace(/\.pdf$/i, "");
}

export function debounce<A extends unknown[]>(fn: (...args: A) => void, wait: number): (...args: A) => void {
  let timer = 0;
  return (...args: A) => {
    window.clearTimeout(timer);
    timer = window.setTimeout(() => fn(...args), wait);
  };
}

export function nextFrame(): Promise<void> {
  return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

/** Parses `#rrggbb` into 0–1 channels. */
export function rgb(hex: string): [number, number, number] {
  const value = hex.replace("#", "");
  return [parseInt(value.slice(0, 2), 16) / 255, parseInt(value.slice(2, 4), 16) / 255, parseInt(value.slice(4, 6), 16) / 255];
}

export function isValidColor(value: string): boolean {
  return /^#[0-9a-f]{6}$/i.test(value);
}

export interface SavedFile {
  name: string;
  mime: string;
  bytes: Uint8Array;
}

/** Set by browser scenarios in development to receive files instead of downloading them. */
export const downloadSink: { save?: (file: SavedFile) => void } = {};

export function saveBlob(bytes: Uint8Array | Blob, name: string, mime = "application/pdf"): void {
  const blob = bytes instanceof Blob ? bytes : new Blob([bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer], { type: mime });
  if (import.meta.env.DEV && downloadSink.save) {
    void blob.arrayBuffer().then((buffer) => downloadSink.save!({ name, mime, bytes: new Uint8Array(buffer) }));
    return;
  }
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 30000);
}

export function isPdfFile(file: File): boolean {
  return /\.pdf$/i.test(file.name) || file.type === "application/pdf";
}

/** Asks the user to choose files; resolves to an empty list when nothing is chosen. */
export function pickFiles(accept: string, multiple = false): Promise<File[]> {
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = accept;
    input.multiple = multiple;
    input.hidden = true;
    document.body.append(input);
    input.addEventListener("change", () => {
      const files = Array.from(input.files ?? []);
      input.remove();
      resolve(files);
    }, { once: true });
    input.addEventListener("cancel", () => {
      input.remove();
      resolve([]);
    }, { once: true });
    input.click();
  });
}

export function readFileBytes(file: Blob): Promise<Uint8Array> {
  return file.arrayBuffer().then((buffer) => new Uint8Array(buffer));
}
