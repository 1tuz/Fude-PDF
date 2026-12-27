// Start of Fude PDF: the viewer, the frame around it, and the features.
import "./base.css";
import "./app.css";
import { Viewer } from "./viewer/viewer";
import { mountTranslations } from "./ui/i18n";
import { attachInteractions, hooks } from "./viewer/interactions";
import { mountShell } from "./shell/shell";
import { registerInspectorActions } from "./shell/inspector";
import { store, openDocument, applyOp, openDialog, currentDoc } from "./state/actions";


const viewer = new Viewer();
mountShell(viewer);
const refreshTranslations = mountTranslations(() => store.get().settings.language, () => store.get().dialog?.name ?? null);
store.subscribe((state, previous) => { if (state.settings.language !== previous.settings.language) refreshTranslations(); });
attachInteractions(viewer);
registerInspectorActions();
registerHooks();

// Features register their dialogs and actions; each module is loaded once here.
const features = await Promise.all([
  import("./features/document"),
  import("./features/text"),
  import("./features/export"),
  import("./features/signature"),
  import("./features/organize"),
  import("./features/pages"),
  import("./features/protect"),
  import("./features/redact"),
  import("./features/forms"),
  import("./features/search"),
  import("./features/ocr"),
  import("./features/convert"),
  import("./features/scan"),
  import("./features/compare"),
  import("./features/flows"),
  import("./features/recovery"),
]);
for (const feature of features) feature.register();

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
