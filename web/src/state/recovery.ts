// Recovery copies: when the setting is on, the original file and the command log of a
// document with unsaved changes are kept in IndexedDB, so work survives a crash or an
// accidental close. Passwords are never written; a protected file asks again.
import { addImage, addSource, applyOp, closeDocument, openDocument, rememberFile, store, toast } from "./actions";
import { idbAll, idbClear, idbDelete, idbPut } from "./storage";
import type { Operation } from "../engine/types";
import { runtimes } from "./store";

export interface RecoverySource {
  bytes: ArrayBuffer;
  needsPassword: boolean;
}

export interface RecoveryEntry {
  /** `doc-<id>-<random>`: identifies the copy. */
  id: string;
  name: string;
  size: number;
  openedAt: number;
  savedAt: number;
  needsPassword: boolean;
  bytes: ArrayBuffer;
  log: Operation[];
  /** Files whose pages were inserted; without them the log cannot be replayed. */
  sources?: RecoverySource[];
  images?: { bytes: ArrayBuffer; name: string }[];
  unsupported?: boolean;
}

const timers = new Map<number, number>();
const ids = new Map<number, string>();
const restoring = new Set<number>();
let storageGeneration = 0;

/** Schedules a copy of the document a moment after its last change. */
export function scheduleRecovery(docId: number): void {
  if (!store.get().settings.recovery || restoring.has(docId)) return;
  window.clearTimeout(timers.get(docId));
  timers.set(
    docId,
    window.setTimeout(() => void writeRecovery(docId), 1500),
  );
}

export async function writeRecovery(docId: number): Promise<void> {
  const generation = storageGeneration;
  if (!store.get().settings.recovery) return;
  const doc = store.get().docs.find((item) => item.id === docId);
  const client = doc ? clientOf(docId) : null;
  if (!doc || !client || doc.status !== "ready") return;
  if (doc.savedRevision === doc.snapshot.view.revision) {
    await forgetRecovery(docId);
    return;
  }
  let id = ids.get(docId);
  if (!id) {
    id = `doc-${docId}-${Math.random().toString(36).slice(2, 10)}`;
    ids.set(docId, id);
  }
  const bytes = await client.originalBytes();
  const entry: RecoveryEntry = {
    id,
    name: doc.name,
    size: bytes.byteLength,
    openedAt: Date.now(),
    savedAt: Date.now(),
    needsPassword: client.hasPassword,
    bytes: bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer,
    log: client.commands.filter((op) => op.op !== "setSecurity"),
    unsupported: client.commands.some((op) => op.op === "setSecurity"),
    images: Array.from(runtimes.get(docId)?.images.values() ?? []).map((image) => ({ bytes: image.bytes.buffer.slice(image.bytes.byteOffset, image.bytes.byteOffset + image.bytes.byteLength) as ArrayBuffer, name: image.name })),
    sources: client.sourcesForRecovery().map((source) => ({ bytes: source.bytes.buffer.slice(source.bytes.byteOffset, source.bytes.byteOffset + source.bytes.byteLength) as ArrayBuffer, needsPassword: source.needsPassword })),
  };
  if (generation !== storageGeneration || ids.get(docId) !== id || !store.get().settings.recovery || !store.get().docs.some((item) => item.id === docId)) return;
  const stored = await idbPut("recovery", entry);
  if (generation !== storageGeneration || ids.get(docId) !== id || !store.get().settings.recovery || !store.get().docs.some((item) => item.id === docId)) { await idbDelete("recovery", id); return; }
  if (!stored) toast("Браузер не дал место для копии восстановления. Скачайте файл, чтобы не потерять правки", 7000);
}

export async function forgetRecovery(docId: number): Promise<void> {
  window.clearTimeout(timers.get(docId));
  timers.delete(docId);
  const id = ids.get(docId);
  if (id) {
    ids.delete(docId);
    await idbDelete("recovery", id);
  }
}

/** Copies left behind by earlier sessions, newest first. */
export async function listRecovery(): Promise<RecoveryEntry[]> {
  const generation = storageGeneration;
  const entries = await idbAll<RecoveryEntry>("recovery");
  const valid = entries.filter((entry) => entry && entry.bytes);
  for (const entry of valid) {
    if (!entry.log?.some((op) => op.op === "setSecurity")) continue;
    entry.log = entry.log.filter((op) => op.op !== "setSecurity");
    entry.unsupported = true;
    if (generation === storageGeneration) await idbPut("recovery", entry);
  }
  return valid.sort((a, b) => b.savedAt - a.savedAt);
}

export async function removeRecovery(id: string): Promise<void> {
  await idbDelete("recovery", id);
}

/**
 * Opens the copy and replays its commands; the document stays marked as unsaved.
 * Files that were inserted are registered first so the log can name them.
 */
export async function restoreRecovery(entry: RecoveryEntry, password?: string, sourcePasswords: string[] = []): Promise<number | null> {
  const usesImages = entry.log.some((op) => op.op === "replaceImage" || (op.op === "addObjects" && op.args.objects.some((object) => object.kind === "image")) || (op.op === "updateObject" && op.args.object.kind === "image"));
  if (entry.unsupported || entry.log.some((op) => op.op === "setSecurity") || (usesImages && !entry.images)) {
    toast("Копия не содержит всех данных для восстановления. Откройте исходный файл.", 7000);
    return null;
  }
  const id = await openDocument({ bytes: new Uint8Array(entry.bytes), name: entry.name }, { password });
  const doc = store.get().docs.find((item) => item.id === id);
  if (!doc || doc.status !== "ready") {
    await closeDocument(id, { silent: true });
    toast("Не удалось открыть копию. Проверьте пароль.", 6000);
    return null;
  }
  const failed = async () => {
    await closeDocument(id, { silent: true });
    toast("Не удалось восстановить все изменения. Копия сохранена.", 7000);
    return null;
  };
  restoring.add(id);
  try {
    for (const [index, source] of (entry.sources ?? []).entries()) {
      if (!(await addSource(id, new Uint8Array(source.bytes), sourcePasswords[index]))) return await failed();
    }
    for (const image of entry.images ?? []) {
      if (await addImage(id, new Uint8Array(image.bytes), image.name) === null) return await failed();
    }
    for (const operation of entry.log) {
      if (!(await applyOp(id, operation))) return await failed();
    }
  } finally {
    restoring.delete(id);
  }
  ids.set(id, entry.id);
  scheduleRecovery(id);
  if (doc.file) rememberFile({ ...doc.file, handle: null });
  toast("Несохранённые изменения восстановлены");
  return id;
}

/** Removes every copy (the user turned the setting off or clears the browser data). */
export async function clearRecovery(): Promise<boolean> {
  storageGeneration++;
  for (const timer of timers.values()) window.clearTimeout(timer);
  timers.clear();
  ids.clear();
  const cleared = await idbClear("recovery");
  if (!cleared) toast("Не удалось удалить копии восстановления из браузера", 8000);
  return cleared;
}

function clientOf(docId: number) {
  return runtimes.get(docId)?.client ?? null;
}
