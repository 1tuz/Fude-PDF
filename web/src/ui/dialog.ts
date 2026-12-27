// The single modal dialog of the application (the `#modal` element of the shell).
// Content is replaced for every dialog; the native `<dialog>` gives focus trapping,
// Escape and the backdrop.
import { byId, button, esc, filler, icon } from "./dom";
import { closeDialog } from "../state/actions";

export interface DialogOptions {
  title: string;
  /** The wide "catalog" variant. */
  wide?: boolean;
  /** Extra class of the `<dialog>` element. */
  className?: string;
  body?: string | HTMLElement;
  /** Called when the dialog closes for any reason. */
  onClose?: () => void;
}

export interface DialogHandle {
  /** The content column below the title. */
  root: HTMLElement;
  modal: HTMLDialogElement;
  key: string;
  signal: AbortSignal;
  close(replacing?: boolean): void;
  setBody(body: string | HTMLElement): void;
  setTitle(title: string): void;
}

let current: DialogHandle | null = null;
let returnFocus: HTMLElement | null = null;

export function isDialogOpen(): boolean {
  return current !== null;
}

export function openDialog(options: DialogOptions): DialogHandle {
  const modal = byId<HTMLDialogElement>("modal");
  current?.close();
  returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  modal.className = options.className ?? (options.wide ? "catalog" : "");
  modal.innerHTML = `<div class="row dialogHead"><h2 id="modalTitle">${esc(options.title)}</h2>${filler}${button("close", "x", "Закрыть")}</div><div class="stack"></div>`;
  const root = modal.querySelector<HTMLElement>(".stack")!;
  const lifetime = new AbortController();
  const handle: DialogHandle = {
    signal: lifetime.signal,
    key: "",
    root,
    modal,
    close(replacing = false) {
      if (current !== handle) return;
      current = null;
      lifetime.abort();
      const notice = modal.querySelector("#toast");
      if (notice) document.body.append(notice);
      if (modal.open) modal.close();
      root.replaceChildren();
      if (!replacing) closeDialog();
      options.onClose?.();
      const target = returnFocus;
      returnFocus = null;
      if (target?.isConnected) target.focus({ preventScroll: true });
    },
    setBody(body) {
      if (typeof body === "string") root.innerHTML = body;
      else root.replaceChildren(body);
    },
    setTitle(title) {
      modal.querySelector("#modalTitle")!.textContent = title;
    },
  };
  handle.setBody(options.body ?? "");
  current = handle;
  // Enter in a one-line field confirms, as in the mockup; Escape closes the dialog.
  modal.onkeydown = (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    const target = event.target;
    if (target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement || target instanceof HTMLButtonElement) return;
    const primary = modal.querySelector<HTMLButtonElement>("button.primary:not(:disabled)");
    if (primary) {
      event.preventDefault();
      primary.click();
    }
  };
  if (!modal.open) modal.showModal();
  modal.querySelector<HTMLElement>("input:not([type=checkbox]):not([type=radio]), select, textarea, button.primary, button.entry")?.focus({ preventScroll: true });
  return handle;
}

/** The open dialog, if any. */
export function currentDialog(): DialogHandle | null {
  return current;
}

export function confirmButtons(action: string, label: string, extraPrimary = ""): string {
  return `<div class="row end">${button("close", null, "Отмена", "", "", "Отмена")}<button type="button" class="primary" data-action="${esc(action)}" ${extraPrimary}>${esc(label)}</button></div>`;
}

export function field(id: string, label: string, value = "", extra = ""): string {
  return `<label>${esc(label)}<input autocomplete="off" id="${esc(id)}" maxlength="400" value="${esc(value)}" ${extra}></label>`;
}

export const entry = (action: string, iconName: string, title: string, hint = ""): string =>
  `<button type="button" data-action="${esc(action)}" class="entry" title="${esc(title)}">${icon(iconName)}<span>${esc(title)}${hint ? `<small>${esc(hint)}</small>` : ""}</span></button>`;

export function note(text: string): string {
  return `<p class="hint">${esc(text)}</p>`;
}
