// Registry of `data-action` handlers and dialog bodies. The shell owns the actions of
// its own controls; every feature registers its own.
import { currentDialog, type DialogHandle } from "../ui/dialog";
import type { DocState } from "../state/store";
import type { DialogState } from "../state/store";

export type ActionHandler = (arg: string, event: Event, element: HTMLElement) => void;

const actions = new Map<string, ActionHandler>();
const dialogs = new Map<DialogState["name"], (dialog: DialogState, handle: DialogHandle, doc: DocState) => void>();

export function registerAction(name: string, handler: ActionHandler): void {
  actions.set(name, handler);
  // A dialog action may hold a PDF, a password input or a signature pad in its closure.
  const owner = currentDialog();
  if (owner) owner.signal.addEventListener("abort", () => {
    if (actions.get(name) === handler) actions.delete(name);
  }, {once:true});
}

export function registerDialog(name: DialogState["name"], render: (dialog: DialogState, handle: DialogHandle, doc: DocState) => void): void {
  dialogs.set(name, render);
}

/** Runs the handler of an action; `false` when nobody owns it. */
export function runAction(action: string, event: Event, element: HTMLElement): boolean {
  const [name, ...rest] = action.split(":");
  const handler = actions.get(name);
  if (!handler) {
    console.warn("[fude] no handler for action", action);
    return false;
  }
  handler(rest.join(":"), event, element);
  return true;
}

export function hasAction(name: string): boolean {
  return actions.has(name);
}

export function renderDialog(dialog: DialogState, handle: DialogHandle, doc: DocState): boolean {
  const render = dialogs.get(dialog.name);
  if (!render) return false;
  render(dialog, handle, doc);
  return true;
}
