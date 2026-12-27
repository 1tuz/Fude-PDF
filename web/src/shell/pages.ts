// The pages panel: a thumbnail strip with the page numbers. Thumbnails are drawn when
// they scroll into view (page content from PDF.js plus the objects of the model).
import { goPage } from "../state/actions";
import type { DocState } from "../state/store";
import { byId } from "../ui/dom";
import type { Viewer } from "../viewer/viewer";
import { viewSize } from "../viewer/geometry";

interface Thumb {
  button: HTMLButtonElement;
  canvas: HTMLCanvasElement;
  pageId: number;
  drawn: string;
  token: { cancelled: boolean };
}

const thumbs: Thumb[] = [];
let observer: IntersectionObserver | null = null;
let structureKey = "";
let doc: DocState | null = null;
let viewer: Viewer | null = null;
let width = 112;

function pagesKey(state: DocState): string {
  return `${state.id}|${state.snapshot.view.pages.map((page) => `${page.id}:${page.rotation}:${Math.round(page.width)}x${Math.round(page.height)}`).join(",")}`;
}

export function renderPages(state: DocState, instance: Viewer, before: DocState | null): void {
  doc = state;
  viewer = instance;
  width = innerWidth > 1300 ? 112 : 96;
  const list = byId("thumbs");
  const key = pagesKey(state);
  const rebuild = key !== structureKey || thumbs.length !== state.snapshot.view.pages.length;
  if (rebuild) {
    structureKey = key;
    for (const thumb of thumbs) thumb.token.cancelled = true;
    observer?.disconnect();
    list.replaceChildren();
    thumbs.length = 0;
    if (!observer && typeof IntersectionObserver === "function") {
      observer = new IntersectionObserver((entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          const thumb = thumbs.find((item) => item.button === entry.target);
          if (thumb) void draw(thumb);
        }
      }, { root: list, rootMargin: "600px" });
    }
    state.snapshot.view.pages.forEach((page, index) => {
      const size = viewSize(page);
      const button = document.createElement("button");
      button.type = "button";
      button.className = "thumb";
      button.dataset.action = "page:" + index;
      button.setAttribute("aria-label", `Страница ${index + 1}`);
      const frame = document.createElement("div");
      frame.style.width = `${width}px`;
      frame.style.height = `${(width * size.y) / size.x}px`;
      frame.style.pointerEvents = "none";
      const canvas = document.createElement("canvas");
      frame.append(canvas);
      const label = document.createElement("span");
      label.textContent = String(index + 1);
      button.append(frame, label);
      button.addEventListener("click", (event) => {
        if (!(event.shiftKey || event.ctrlKey || event.metaKey)) return;
        event.stopImmediatePropagation();
        togglePageSelection(index);
      });
      list.append(button);
      const thumb = { button, canvas, pageId: page.id, drawn: "", token: { cancelled: false } };
      thumbs.push(thumb);
      observer?.observe(button);
    });
  }
  for (const [index, thumb] of thumbs.entries()) {
    thumb.button.setAttribute("aria-current", index === state.page ? "true" : "false");
    const selection = state.selection;
    thumb.button.classList.toggle("sel", selection?.kind === "pages" && selection.pageIds.includes(thumb.pageId));
    const inView = thumb.button.dataset.seen === "1";
    if (inView && thumb.drawn !== drawKey(state)) void draw(thumb);
  }
  const current = thumbs[state.page];
  if (current && (rebuild || !before || before.page !== state.page)) {
    const top = current.button.offsetTop;
    if (top < list.scrollTop || top + current.button.offsetHeight > list.scrollTop + list.clientHeight) current.button.scrollIntoView({ block: "nearest" });
  }
}

function drawKey(state: DocState): string {
  return `${state.base?.version ?? 0}|${state.snapshot.view.revision}`;
}

function togglePageSelection(index: number): void {
  if (!doc) return;
  const pageId = doc.snapshot.view.pages[index].id;
  const selection = doc.selection;
  const ids = selection?.kind === "pages" ? selection.pageIds : [];
  const next = ids.includes(pageId) ? ids.filter((id) => id !== pageId) : [...ids, pageId];
  import("../state/actions").then((actions) => actions.select(doc!.id, next.length ? { kind: "pages", pageIds: next } : null));
}

async function draw(thumb: Thumb): Promise<void> {
  if (!doc || !viewer) return;
  const index = doc.snapshot.view.pages.findIndex((page) => page.id === thumb.pageId);
  if (index < 0) return;
  const key = drawKey(doc);
  thumb.token.cancelled = true;
  const token = { cancelled: false };
  thumb.token = token;
  thumb.button.dataset.seen = "1";
  const canvas = await instanceThumbnail(index, width, token).catch(error => {
    if (!token.cancelled && doc && doc.id === viewer?.docId && key === drawKey(doc)) console.warn("[fude] thumbnail", error);
    return null;
  });
  if (token.cancelled || !canvas) return;
  if (thumb.canvas !== canvas) {
    thumb.canvas.replaceWith(canvas);
    thumb.canvas = canvas;
  }
  thumb.drawn = key;
}

function instanceThumbnail(index: number, w: number, token: { cancelled: boolean }): Promise<HTMLCanvasElement | null> {
  if (!viewer || !doc) return Promise.resolve(null);
  return viewer.thumbnail(doc, index, w).then((canvas) => (token.cancelled ? null : canvas));
}

export function refreshThumbs(): void {
  if (!doc) return;
  for (const thumb of thumbs) {
    if (thumb.button.dataset.seen === "1") void draw(thumb);
  }
}

export function goToPage(index: number): void {
  if (doc) goPage(doc.id, index);
}
