import { addSource, applyOp, closeDocument, forgetRecent, openDialog, openDocument, reportError, store, toast, updateSettings } from "../state/actions";
import { clearRecovery, listRecovery, removeRecovery, restoreRecovery } from "../state/recovery";
import { byId, esc } from "../ui/dom";
import { currentDialog } from "../ui/dialog";
import { registerAction, registerDialog } from "./registry";

export function register(): void {
  registerAction("settings", () => openDialog({ name: "settings" }));
  registerAction("recentFiles", () => { currentDialog()?.close(); openDialog({ name: "recent" }); });
  registerDialog("settings", (_dialog, handle) => {
    const settings = store.get().settings;
    handle.root.innerHTML = `<label>Язык интерфейса<select id="interfaceLanguage"><option value="ru" ${settings.language === "ru" ? "selected" : ""}>Русский</option><option value="en" ${settings.language === "en" ? "selected" : ""}>English</option><option value="ja" ${settings.language === "ja" ? "selected" : ""}>日本語</option></select></label><label class="check"><input type="checkbox" data-action="privacy:recent" ${settings.recent ? "checked" : ""}>Запоминать недавние файлы</label><label class="check"><input type="checkbox" data-action="privacy:recovery" ${settings.recovery ? "checked" : ""}>Хранить копии для восстановления</label><p>Копии и список файлов хранятся в этом браузере.</p><button type="button" data-action="recentFiles" ${store.get().recent.length ? "" : "hidden"}>Недавние файлы</button><button type="button" data-action="showRecovery" ${settings.recovery ? "" : "hidden"}>Копии для восстановления</button><button type="button" data-action="clearRecovery" hidden>Удалить копии восстановления</button><div id="recoveryList"></div>`;
    byId<HTMLSelectElement>("interfaceLanguage").addEventListener("change", (event) => {
      const language = (event.currentTarget as HTMLSelectElement).value;
      if (language !== "ru" && language !== "en" && language !== "ja") return;
      if (!updateSettings({ language })) toast("Не удалось сохранить язык в браузере", 6000);
    });
    const list = byId("recoveryList");
    const showCopies = handle.root.querySelector<HTMLButtonElement>('[data-action="showRecovery"]')!;
    const clearCopies = handle.root.querySelector<HTMLButtonElement>('[data-action="clearRecovery"]')!;
    handle.root.querySelector<HTMLInputElement>('[data-action="privacy:recovery"]')!.onchange = event => {
      showCopies.hidden = !(event.target as HTMLInputElement).checked;
      clearCopies.hidden = true;
      list.replaceChildren();
    };
    handle.root.querySelector<HTMLInputElement>('[data-action="privacy:recent"]')!.onchange = () => {
      handle.root.querySelector<HTMLButtonElement>('[data-action="recentFiles"]')!.hidden = !store.get().recent.length;
    };
    // A password is typed into the row of the copy; it goes to the engine and is not kept.
    const askSecret = (row: HTMLElement, label: string) => new Promise<string | null>((resolve) => {
      row.innerHTML = `<form class="secret"><label>${esc(label)}<input type="password" autocomplete="off" spellcheck="false"></label><div class="row end"><button type="button" class="back">Отмена</button><button type="submit" class="primary">Открыть</button></div></form>`;
      const form = row.querySelector("form")!;
      const input = form.querySelector<HTMLInputElement>("input")!;
      form.onsubmit = (event) => { event.preventDefault(); resolve(input.value); };
      form.querySelector<HTMLButtonElement>(".back")!.onclick = () => resolve(null);
      input.focus();
    });
    const show = async () => {
      const entries = await listRecovery();
      if (currentDialog() !== handle || !store.get().settings.recovery) return;
      clearCopies.hidden = !entries.length;
      list.innerHTML = entries.length ? entries.map((entry, i) => `<div class="row"><span class="grow">${esc(entry.name)} · ${esc(new Date(entry.savedAt).toLocaleString())}</span><button type="button" data-action="restoreCopy:${i}">Восстановить</button><button type="button" data-action="deleteCopy:${i}">Удалить</button></div>`).join("") : "<p>Копий нет.</p>";
      registerAction("restoreCopy", (arg) => void (async () => {
        const entry = entries[Number(arg)]; if (!entry) return;
        const row = list.children[Number(arg)] as HTMLElement | null;
        let password: string | undefined;
        if (entry.needsPassword) {
          const value = await askSecret(row!, "Пароль исходного PDF");
          if (value === null) return void show();
          password = value;
        }
        const sourcePasswords: string[] = [];
        for (const [index, source] of (entry.sources ?? []).entries()) {
          if (!source.needsPassword) continue;
          const value = await askSecret(row!, `Пароль вставленного файла ${index + 1}`);
          if (value === null) return void show();
          sourcePasswords[index] = value;
        }
        if (await restoreRecovery(entry, password, sourcePasswords) === null) await show();
        else handle.close();
      })().catch(reportError));
      registerAction("deleteCopy", (arg) => void (async () => { const entry = entries[Number(arg)]; if (entry && window.confirm(`Удалить копию «${entry.name}»?`)) { await removeRecovery(entry.id); await show(); } })());
    };
    registerAction("showRecovery", () => void show().catch(reportError));
    registerAction("clearRecovery", () => void (async () => { if (!window.confirm("Удалить все копии восстановления?")) return; await clearRecovery(); await show(); })().catch(reportError));
  });
  registerDialog("recent", (_dialog, handle) => {
    const recent = store.get().recent;
    handle.root.innerHTML = recent.length ? recent.map((item, i) => `<div class="row"><button type="button" class="entry grow" data-action="recent:${i}">${esc(item.name)}</button><button type="button" data-action="forgetRecent:${i}">Забыть</button></div>`).join("") : "<p>Недавних файлов нет.</p>";
    registerAction("forgetRecent", (arg) => { const item = recent[Number(arg)]; if (item) { forgetRecent(item.name, item.size); handle.close(); openDialog({ name: "recent" }); } });
  });
}
