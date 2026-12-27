// Storage that may be missing (private mode, quota, denied): every access is guarded
// and a failure never stops the editor. Only settings and the list of recent files go
// to `localStorage`; recovery copies go to IndexedDB (see `recovery.ts`).
export interface StorageLike {
  get<T>(key: string, fallback: T): T;
  set(key: string, value: unknown): boolean;
  remove(key: string): void;
}

function memory(): StorageLike {
  const map = new Map<string, string>();
  return {
    get<T>(key: string, fallback: T): T {
      const raw = map.get(key);
      return raw === undefined ? fallback : (JSON.parse(raw) as T);
    },
    set(key: string, value: unknown): boolean {
      map.set(key, JSON.stringify(value));
      return false;
    },
    remove(key: string): void {
      map.delete(key);
    },
  };
}

function local(): StorageLike {
  let backend: Storage | null = null;
  try {
    backend = window.localStorage;
    const probe = "__fude_probe__";
    backend.setItem(probe, "1");
    backend.removeItem(probe);
  } catch {
    backend = null;
  }
  if (!backend) return memory();
  return {
    get<T>(key: string, fallback: T): T {
      try {
        const raw = backend!.getItem(key);
        return raw === null ? fallback : (JSON.parse(raw) as T);
      } catch {
        return fallback;
      }
    },
    set(key: string, value: unknown): boolean {
      try {
        backend!.setItem(key, JSON.stringify(value));
        return true;
      } catch {
        return false;
      }
    },
    remove(key: string): void {
      try {
        backend!.removeItem(key);
      } catch {
        // nothing to do
      }
    },
  };
}

let instance: StorageLike | null = null;

export function settingsStorage(): StorageLike {
  if (!instance) instance = local();
  return instance;
}

/** Whether settings really persist; the interface says so when they do not. */
export function storageAvailable(): boolean {
  const probe = settingsStorage().set("__fude_available__", Date.now());
  settingsStorage().remove("__fude_available__");
  return probe;
}

export const KEYS = {
  theme: "fude-pdf.theme.v1",
  settings: "fude-pdf.settings.v1",
  recent: "fude-pdf.recent.v1",
  signatures: "fude-pdf.signatures.v1",
  flows: "fude-pdf.flows.v1",
};

export function dbName(): string {
  return "fude-pdf";
}

/** Opens the IndexedDB used for file handles and recovery copies; `null` when unavailable. */
export async function openDatabase(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === "undefined") return null;
  try {
    return await new Promise<IDBDatabase>((resolve, reject) => {
      const request = indexedDB.open(dbName(), 1);
      request.onupgradeneeded = () => {
        const db = request.result;
        if (!db.objectStoreNames.contains("handles")) db.createObjectStore("handles");
        if (!db.objectStoreNames.contains("recovery")) db.createObjectStore("recovery", { keyPath: "id" });
      };
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
      request.onblocked = () => reject(new Error("blocked"));
    });
  } catch {
    return null;
  }
}

export async function idbPut<T>(store: "handles" | "recovery", value: T, key?: IDBValidKey): Promise<boolean> {
  const db = await openDatabase();
  if (!db) return false;
  try {
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(store, "readwrite");
      tx.objectStore(store).put(value, key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error);
    });
    return true;
  } catch {
    return false;
  } finally {
    db.close();
  }
}

export async function idbGet<T>(store: "handles" | "recovery", key: IDBValidKey): Promise<T | undefined> {
  const db = await openDatabase();
  if (!db) return undefined;
  try {
    return await new Promise<T | undefined>((resolve) => {
      const tx = db.transaction(store, "readonly");
      const request = tx.objectStore(store).get(key);
      request.onsuccess = () => resolve(request.result as T | undefined);
      request.onerror = () => resolve(undefined);
    });
  } catch {
    return undefined;
  } finally {
    db.close();
  }
}

export async function idbAll<T>(store: "handles" | "recovery"): Promise<T[]> {
  const db = await openDatabase();
  if (!db) return [];
  try {
    return await new Promise<T[]>((resolve) => {
      const tx = db.transaction(store, "readonly");
      const request = tx.objectStore(store).getAll();
      request.onsuccess = () => resolve((request.result ?? []) as T[]);
      request.onerror = () => resolve([]);
    });
  } catch {
    return [];
  } finally {
    db.close();
  }
}

export async function idbDelete(store: "handles" | "recovery", key: IDBValidKey): Promise<void> {
  const db = await openDatabase();
  if (!db) return;
  try {
    await new Promise<void>((resolve) => {
      const tx = db.transaction(store, "readwrite");
      tx.objectStore(store).delete(key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
      tx.onabort = () => resolve();
    });
  } finally {
    db.close();
  }
}

/** Deletes all entries from one IndexedDB store. */
export async function idbClear(store: "handles" | "recovery"): Promise<boolean> {
  const db = await openDatabase();
  if (!db) return false;
  try {
    return await new Promise<boolean>((resolve) => {
      const tx = db.transaction(store, "readwrite");
      tx.objectStore(store).clear();
      tx.oncomplete = () => resolve(true);
      tx.onerror = () => resolve(false);
      tx.onabort = () => resolve(false);
    });
  } finally { db.close(); }
}

/** Removes every trace of the application in this browser profile. */
export async function clearAllData(): Promise<string[]> {
  const removed: string[] = [];
  const storage = settingsStorage();
  for (const key of Object.values(KEYS)) storage.remove(key);
  removed.push("Настройки и список недавних файлов");
  const db = await openDatabase();
  if (db) {
    const names = Array.from(db.objectStoreNames);
    await new Promise<void>((resolve) => {
      const tx = db.transaction(names, "readwrite");
      for (const name of names) tx.objectStore(name).clear();
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
      tx.onabort = () => resolve();
    });
    db.close();
    if (names.length) removed.push("Копии для восстановления и доступ к файлам");
  }
  if ("caches" in window) {
    const keys = await caches.keys();
    await Promise.all(keys.map((key) => caches.delete(key)));
  }
  return removed;
}
