import { registerAction, registerDialog } from "./registry";
import { applyOp, openDialog, toast } from "../state/actions";
import { byId } from "../ui/dom";
import { confirmButtons, note } from "../ui/dialog";

export function register(): void {
  for (const name of ["security","flatten","compress"] as const) registerAction(name, () => openDialog({name}));
  registerDialog("security", (_dialog, handle, doc) => {
    handle.root.innerHTML = `<label>Пароль для открытия<input id="userPassword" type="password" autocomplete="new-password"></label><label>Пароль владельца<input id="ownerPassword" type="password" autocomplete="new-password"></label>${note("Оставьте оба поля пустыми, чтобы сохранить копию без пароля. Пароли хранятся только в памяти этой вкладки. После изменения защиты сохраните копию: автоматическое восстановление таких правок недоступно.")}${confirmButtons("setSecurity","Применить")}`;
    registerAction("setSecurity", () => void (async () => { const user = byId<HTMLInputElement>("userPassword").value; const owner = byId<HTMLInputElement>("ownerPassword").value; if (user && !owner) return toast("Введите также пароль владельца"); if(await applyOp(doc.id,{op:"setSecurity",args:{security:{user:user || null,owner:owner || null}}})) handle.close(); })());
  });
  registerDialog("flatten", (_dialog, handle, doc) => {
    handle.root.innerHTML = `<label><input id="flattenFields" type="checkbox" checked> Поля формы</label><label><input id="flattenAnnotations" type="checkbox" checked> Аннотации</label>${note("Содержимое сохранится на страницах и перестанет быть интерактивным.")}${confirmButtons("doFlatten","Объединить")}`;
    registerAction("doFlatten", () => void (async () => { const fields = byId<HTMLInputElement>("flattenFields").checked, annotations = byId<HTMLInputElement>("flattenAnnotations").checked; if (!fields && !annotations) return toast("Выберите, что объединить"); if(await applyOp(doc.id,{op:"flatten",args:{pageIds:doc.snapshot.view.pages.map(p=>p.id),fields,annotations}})) handle.close(); })());
  });
  registerDialog("compress", (_dialog, handle, doc) => {
    handle.root.innerHTML = `<label>Качество изображений (10–100)<input id="quality" type="number" min="10" max="100" value="75"></label><label>Максимальное разрешение, DPI<input id="dpi" type="number" min="36" max="600" value="150"></label>${note("После сохранения сравните размер и читаемость копии с оригиналом.")}${confirmButtons("doCompress","Применить")}`;
    registerAction("doCompress", () => void (async () => { const quality=Number(byId<HTMLInputElement>("quality").value), maxDpi=Number(byId<HTMLInputElement>("dpi").value); if(!Number.isInteger(quality)||quality<10||quality>100||!Number.isInteger(maxDpi)||maxDpi<36||maxDpi>600) return toast("Проверьте качество и разрешение"); if(await applyOp(doc.id,{op:"compress",args:{quality,maxDpi}})) handle.close(); })());
  });
}
