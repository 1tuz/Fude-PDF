import { registerAction, registerDialog } from "./registry";
import { addImage, adoptSnapshot, currentDoc, openDialog, reportError, runtime, toast } from "../state/actions";
import { byId } from "../ui/dom";
import { confirmButtons } from "../ui/dialog";
import { parsePages } from "./organize";

export function register(): void {
  for (const name of ["pageNumbers", "watermark"] as const) {
    registerAction(name, () => openDialog({name}));
    registerDialog(name, (_dialog, handle, doc) => {
      handle.root.innerHTML = `${name === "pageNumbers" ? `<label>Формат ({n} — номер, {total} — число страниц)<input id="format" value="{n} / {total}"></label><label>Расположение<select id="position"><option value="bottomCenter">Снизу по центру</option><option value="bottomLeft">Снизу слева</option><option value="bottomRight">Снизу справа</option><option value="topCenter">Сверху по центру</option><option value="topLeft">Сверху слева</option><option value="topRight">Сверху справа</option></select></label>` : `<label>Текст<input id="watermarkText" value="Копия"></label><label>Или изображение<input id="watermarkImage" type="file" accept="image/png,image/jpeg"></label><label>Прозрачность, %<input id="watermarkOpacity" type="number" min="0" max="100" value="15"></label>`}<label>Страницы (например, 1, 3-5; пусто — все)<input id="pageRange"></label>${confirmButtons("generatePages", "Добавить")}`;
      registerAction("generatePages", () => void (async () => {
        if (currentDoc()?.id !== doc.id) return;
        const ids = parsePages(byId<HTMLInputElement>("pageRange").value, doc.snapshot.view.pages.map(p => p.id)); if (!ids) return;
        try {
          let spec: unknown;
          if (name === "pageNumbers") spec = {format:byId<HTMLInputElement>("format").value, position:byId<HTMLSelectElement>("position").value};
          else {
            const file = byId<HTMLInputElement>("watermarkImage").files?.[0]; const opacity = Number(byId<HTMLInputElement>("watermarkOpacity").value);
            if (!Number.isInteger(opacity) || opacity < 0 || opacity > 100) return toast("Укажите прозрачность от 0 до 100");
            if (file) { const image = await createImageBitmap(file); const width = image.width, height = image.height; image.close(); const src = await addImage(doc.id, new Uint8Array(await file.arrayBuffer()), file.name); if (src === null) return; spec = {type:"image", src, width, height, opacity}; }
            else spec = {type:"text", text:byId<HTMLInputElement>("watermarkText").value, opacity};
          }
          const result = await runtime(doc.id).client.generate(name, spec, ids); adoptSnapshot(doc.id, result.snapshot); handle.close(); toast(`Добавлено: ${result.applied}`);
        } catch (error) { reportError(error); }
      })());
    });
  }
}
