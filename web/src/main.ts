// Start of Fude PDF: the viewer, the frame around it, and the features.
import "./base.css";
import "./app.css";
import { Viewer } from "./viewer/viewer";
import { mountTranslations } from "./ui/i18n";
import { attachInteractions, hooks } from "./viewer/interactions";
import { mountShell } from "./shell/shell";
import { registerInspectorActions } from "./shell/inspector";
import { store, openDocument, applyOp, openDialog, currentDoc } from "./state/actions";
import * as documentFeature from "./features/document";
import * as textFeature from "./features/text";
import * as exportFeature from "./features/export";
import * as signatureFeature from "./features/signature";
import * as organizeFeature from "./features/organize";
import * as pagesFeature from "./features/pages";
import * as protectFeature from "./features/protect";
import * as redactFeature from "./features/redact";
import * as formsFeature from "./features/forms";
import * as searchFeature from "./features/search";
import * as ocrFeature from "./features/ocr";
import * as convertFeature from "./features/convert";
import * as scanFeature from "./features/scan";
import * as compareFeature from "./features/compare";
import * as flowsFeature from "./features/flows";
import * as recoveryFeature from "./features/recovery";

const viewer = new Viewer();
mountShell(viewer);
const refreshTranslations = mountTranslations(() => store.get().settings.language, () => store.get().dialog?.name ?? null);
store.subscribe((state, previous) => { if (state.settings.language !== previous.settings.language) refreshTranslations(); });
attachInteractions(viewer);
registerInspectorActions();
registerHooks();

// Register every tool before the first interaction, even on a cold network load.
for (const feature of [
  documentFeature,
  textFeature,
  exportFeature,
  signatureFeature,
  organizeFeature,
  pagesFeature,
  protectFeature,
  redactFeature,
  formsFeature,
  searchFeature,
  ocrFeature,
  convertFeature,
  scanFeature,
  compareFeature,
  flowsFeature,
  recoveryFeature,
]) feature.register();
document.body.removeAttribute("inert");

if (import.meta.env.PROD && "serviceWorker" in navigator && /^https?:$/.test(location.protocol) && location.hostname !== "tauri.localhost") {
  void navigator.serviceWorker.register("./sw.js").catch(() => console.warn("[fude] Offline cache unavailable"));
}

// Fonts of the embedded families must be ready before anything draws text.
void Promise.all([document.fonts.load('100px Manrope', "Я"), document.fonts.load('700 100px Manrope', "Я"), document.fonts.load("100px Prata", "Я")]).catch(() => undefined);

// Development and test hook: lets browser scenarios open files and read the state.
interface FudeDebug {
  store: typeof store;
  openDocument: typeof openDocument;
  applyOp: typeof applyOp;
  openDialog: typeof openDialog;
  viewer: Viewer;
}
if (import.meta.env.DEV) (window as unknown as { fude: FudeDebug }).fude = { store, openDocument, applyOp, openDialog, viewer };
void currentDoc;

function registerHooks(): void {
  hooks.shapeKind = () => current()?.shapeKind ?? "square";
  hooks.fieldType = () => current()?.fieldType ?? null;
  // The remaining hooks are set by their features (text, notes, links, images, forms).
}

function current() {
  const state = store.get();
  return state.docs.find((doc) => doc.id === state.active);
}
