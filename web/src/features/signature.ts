import { registerDialog } from "./registry";
import { fontMetrics } from "../engine/metrics";
import type { Overlay } from "../engine/types";
import { addImage, applyOp, reportError, runtime, select, setTool, toast } from "../state/actions";
import { objectsOf } from "../state/store";
import { KEYS, settingsStorage, storageAvailable } from "../state/storage";
import { byId, clamp, filler, icon, isValidColor } from "../ui/dom";
import { inkBounds, strokeAll } from "../viewer/geometry";

type Sample = { color: string; w: number; h: number } & (
  { name: string } | { lines: number[][][]; width: number } | { image: string }
);

function valid(s: Sample): boolean {
  if (!s || typeof s !== "object" || !isValidColor(s.color) || ![s.w,s.h].every(n => Number.isFinite(n) && n > 0)) return false;
  if ("image" in s) return /^data:image\/png;base64,[A-Za-z0-9+/]+=*$/.test(s.image);
  if ("name" in s) return typeof s.name === "string" && !!s.name.trim();
  return Number.isFinite(s.width) && s.width > 0 && Array.isArray(s.lines) && s.lines.length > 0 &&
    s.lines.every(line => Array.isArray(line) && line.length > 0 && line.every(p => Array.isArray(p) && p.length === 2 && p.every(Number.isFinite)));
}

function paint(canvas: HTMLCanvasElement, s: Sample): void {
  const ctx = canvas.getContext("2d")!;
  const scale = Math.min((canvas.width - 22) / s.w, (canvas.height - 18) / s.h);
  ctx.save();
  ctx.translate((canvas.width - s.w * scale) / 2, (canvas.height - s.h * scale) / 2);
  ctx.scale(scale, scale);
  if ("name" in s) {
    // The way the page and the file draw it: serif face, slanted, the height fixed by the frame.
    const metrics = fontMetrics["Prata-Regular"];
    const size = s.h / (metrics.ascent - metrics.descent);
    ctx.fillStyle = s.color;
    ctx.font = `${size}px "Prata"`;
    ctx.textBaseline = "alphabetic";
    ctx.translate(6, metrics.ascent * size);
    ctx.transform((s.w - 12) / Math.max(1, ctx.measureText(s.name).width), 0, -0.2, 1, 0, 0);
    ctx.fillText(s.name, 0, 0);
  } else if ("image" in s) {
    const img = new Image();
    const transform = ctx.getTransform();
    img.onload = () => { ctx.save(); ctx.setTransform(transform); ctx.drawImage(img, 0, 0, s.w, s.h); ctx.restore(); };
    img.src = s.image;
  } else {
    const b = inkBounds(s.lines, s.width);
    ctx.scale(s.w / b.w, s.h / b.h);
    ctx.translate(-b.x, -b.y);
    strokeAll(ctx, s.lines, s.width, s.color);
  }
  ctx.restore();
}

export function register(): void {
  registerDialog("signature", (dialog, handle, doc) => {
    if (dialog.name !== "signature") return;
    const { pageId } = dialog;
    const page = doc.snapshot.view.pages.find(p => p.id === pageId);
    if (!page) return handle.close();
    const storage = settingsStorage();
    const available = storageAvailable();
    handle.setBody('<div id="signModes" role="group" aria-label="Способ добавления"></div><div id="signContent"></div><p id="signError" role="alert"></p>');
    const panel = byId("signContent"), modes = byId("signModes"), error = byId("signError");
    const read = () => {
      const items = storage.get<Sample[]>(KEYS.signatures, []);
      return Array.isArray(items) ? items.filter(valid) : [];
    };
    function save(s: Sample, remove = false): boolean {
      const next = read().filter(item => JSON.stringify(item) !== JSON.stringify(s));
      if (!remove) next.unshift(s);
      if (available && storage.set(KEYS.signatures, next)) return true;
      error.textContent = "Не удалось записать библиотеку. Проверьте доступ и свободное место в браузере.";
      return false;
    }
    let pending = false;
    async function place(s: Sample) {
      if (pending || !valid(s)) return;
      pending = true;
      try {
        const factor = Math.min(1, page!.width / s.w, page!.height / s.h);
        const w = s.w * factor, h = s.h * factor;
        const frame = { id: 0, x: (page!.width-w)/2, y: (page!.height-h)/2, w, h, opacity: 100, angle: 0 };
        let object: Overlay;
        if ("image" in s) {
          const bytes = Uint8Array.from(atob(s.image.split(",")[1]), ch => ch.charCodeAt(0));
          const src = await addImage(doc.id, bytes, "Подпись.png");
          if (src === null) throw new Error("Не удалось вставить изображение");
          object = { ...frame, kind: "image", src, label: "Подпись" };
        } else object = { ...s, ...frame, kind: "signature" };
        const result = await applyOp(doc.id, { op: "addObjects", args: { pageId, objects: [object] } });
        const id = result?.change.created[0];
        if (id === undefined) { error.textContent = "Не удалось добавить подпись на страницу."; return; }
        handle.close();
        setTool(doc.id, "pointer");
        select(doc.id, { kind: "object", pageId, objectId: id });
        document.body.classList.remove("showPages","showProps");
      } catch (e) { reportError(e); error.textContent = "Ошибка при вставке подписи."; }
      finally { pending = false; }
    }
    if (dialog.save != null) {
      const o = objectsOf(doc, pageId).find(o => o.id === dialog.save);
      if (!o) return handle.close();
      const base = { w: o.w, h: o.h, color: o.color ?? "#142947" };
      let sample: Sample;
      if (o.kind === "image") {
        const bitmap = runtime(doc.id).images.get(o.src!)?.bitmap;
        if (!bitmap) return handle.close();
        const c = document.createElement("canvas");
        c.width = bitmap.width; c.height = bitmap.height;
        c.getContext("2d")!.drawImage(bitmap, 0, 0);
        sample = { ...base, image: c.toDataURL() };
      } else sample = o.name ? { ...base, name: o.name } : { ...base, lines: o.lines!, width: o.width! };
      if (valid(sample) && save(sample)) { handle.close(); toast("Подпись сохранена в этом браузере"); }
      return;
    }
    const lines: number[][][] = [];
    let width = 3, color = "#142947", name = "";
    function show(tab: number) {
      error.textContent = "";
      const saved = available ? read() : [];
      if (tab === 3 && !saved.length) tab = 0;
      modes.replaceChildren();
      ["Нарисовать","Ввести","Файл","Сохранённые"].forEach((label, i) => {
        if (i === 3 && !saved.length) return;
        const button = document.createElement("button");
        button.textContent = label;
        button.setAttribute("aria-pressed", String(tab === i));
        button.onclick = () => show(i);
        modes.append(button);
      });
      if (tab === 3) {
        panel.innerHTML = "<p>Выберите подпись для вставки на текущую страницу.</p>";
        saved.forEach((s,i) => {
          const row = document.createElement("div");
          row.className = "row savedSign";
          row.innerHTML = '<button class="useSign" aria-label="Вставить подпись '+(i+1)+'"><canvas width="360" height="120"></canvas>Вставить</button><button class="danger" aria-label="Удалить из сохранённых, подпись '+(i+1)+'">'+icon("trash-2")+'</button>';
          paint(row.querySelector("canvas")!, s);
          row.querySelector("button")!.onclick = () => void place(s);
          row.querySelector<HTMLButtonElement>(".danger")!.onclick = () => {
            row.innerHTML = '<p>Удалить из сохранённых? На страницах подпись останется.</p><button>Отмена</button><button class="danger">Удалить</button>';
            row.querySelector("button")!.onclick = () => show(3);
            row.querySelector<HTMLButtonElement>(".danger")!.onclick = () => { if (save(s,true)) show(3); };
          };
          panel.append(row);
        });
        return;
      }
      const draw = tab === 0;
      panel.innerHTML = (tab === 1 ? '<input id="signName" maxlength="60" aria-label="Имя для подписи" placeholder="Введите имя">' : tab === 2 ? '<label>Изображение подписи<input type="file" id="signFile" accept="image/png,image/jpeg,image/webp"></label>' : "") +
        '<div class="padBox"><canvas id="signPad" width="1120" height="396" aria-label="Поле подписи"></canvas><div id="padHint">'+icon("signature",36)+(draw?"Распишитесь здесь":"Предпросмотр")+'</div></div>'+
        (tab === 2 ? "" : '<div class="row penTools"><div id="inks"></div>'+filler+(draw?'<div id="pens"></div><span class="line"></span><button id="undoInk" aria-label="Отменить штрих">'+icon("undo-2")+'</button><button id="clearInk" aria-label="Очистить">'+icon("trash-2")+'</button>':"")+'</div>')+
        '<label class="saveSign"><input type="checkbox" id="keepSign">Сохранить в этом браузере</label><p class="privacy">Графическая отметка без криптографической защиты. '+(available?"Сохранённые подписи видны всем пользователям этого профиля.":"Хранилище недоступно. Можно вставить без сохранения.")+'</p>'+
        '<div class="row end"><button data-action="close">Отмена</button><button class="primary" id="insertSign">Вставить</button></div>';
      const pad = byId<HTMLCanvasElement>("signPad"), ctx = pad.getContext("2d")!;
      const insert = byId<HTMLButtonElement>("insertSign"), check = byId<HTMLInputElement>("keepSign");
      const hint = byId("padHint");
      let sample: Sample | undefined;
      function redraw() {
        ctx.clearRect(0,0,pad.width,pad.height);
        if (tab !== 2) {
          const box = inkBounds(lines,width);
          ctx.font = '60px "Prata"';
          const metrics = fontMetrics["Prata-Regular"];
          const ratio = draw ? box.w / box.h : (ctx.measureText(name.trim()).width + 12) / (60 * (metrics.ascent - metrics.descent));
          const w = clamp(104*ratio,28,220), h = clamp(w/ratio,16,180);
          sample = draw ? (lines.length ? { color,w,h,lines,width } : undefined) : (name.trim() ? { color,w,h,name:name.trim() } : undefined);
        }
        if (draw) {
          ctx.save(); ctx.scale(2,2); strokeAll(ctx,lines,width,color); ctx.restore();
          byId<HTMLButtonElement>("undoInk").disabled = byId<HTMLButtonElement>("clearInk").disabled = !lines.length;
        } else if (sample) paint(pad,sample);
        hint.hidden = !!sample;
        insert.hidden = insert.disabled = !sample;
      }
      function options<T extends string | number>(id:string, values:T[], labels:string[], active:T, choose:(v:T)=>void) {
        const wrap = byId(id);
        values.forEach((v,i) => {
          const b = document.createElement("button");
          b.title = labels[i]; b.setAttribute("aria-label",labels[i]); b.setAttribute("aria-pressed",String(active === v));
          b.innerHTML = '<i style="'+(id==="inks"?"background:"+v:"height:"+v+"px")+'"></i>';
          b.onclick = () => { for(const t of Array.from(wrap.children)) t.setAttribute("aria-pressed",String(t===b)); choose(v); redraw(); };
          wrap.append(b);
        });
      }
      if (tab !== 2) options("inks",["#142947","#2350ce","#171717"],["Тёмно-синий","Синий","Чёрный"],color,v=>color=v);
      if (draw) {
        options("pens",[1.7,3,5],["Тонкое перо","Среднее перо","Толстое перо"],width,v=>width=v);
        byId("undoInk").onclick = () => { lines.pop(); redraw(); };
        byId("clearInk").onclick = () => { lines.length = 0; redraw(); };
        let pointer: number | null = null;
        function point(e:PointerEvent) {
          const r = pad.getBoundingClientRect();
          const x = Math.round(clamp((e.clientX-r.left)*560/r.width,0,560)), y = Math.round(clamp((e.clientY-r.top)*198/r.height,0,198));
          const line = lines.at(-1)!, last = line.at(-1);
          if (!last || last[0] !== x || last[1] !== y) line.push([x,y]);
        }
        pad.onpointerdown = e => {
          if (e.button !== 0 || pointer !== null) return;
          pointer = e.pointerId; if (e.isTrusted) pad.setPointerCapture(pointer); lines.push([]); point(e); redraw();
        };
        pad.onpointermove = e => { if (pointer === e.pointerId) { for(const p of e.getCoalescedEvents?.() ?? []) point(p); point(e); redraw(); } };
        pad.onpointerup = e => { if(pointer===e.pointerId) { point(e); pointer=null; redraw(); } };
        pad.onpointercancel = pad.onlostpointercapture = e => { if(pointer===e.pointerId) { pointer=null; lines.pop(); redraw(); } };
      } else if (tab === 1) {
        const input = byId<HTMLInputElement>("signName");
        input.value = name; input.oninput = () => { name = input.value; redraw(); }; input.focus();
      } else {
        const file = byId<HTMLInputElement>("signFile");
        file.onchange = async () => {
          sample = undefined; redraw(); error.textContent = "";
          const f = file.files?.[0];
          if (!f) return;
          if (f.size > 25e6) { error.textContent = "Выберите файл до 25 МБ."; return; }
          try {
            const img = await createImageBitmap(f);
            const c = document.createElement("canvas"), scale = Math.min(1,1600/Math.max(img.width,img.height));
            c.width = Math.max(1,Math.round(img.width*scale)); c.height = Math.max(1,Math.round(img.height*scale));
            c.getContext("2d")!.drawImage(img,0,0,c.width,c.height); img.close();
            if (file.files?.[0] !== f) return;
            const size = Math.min(220/c.width,130/c.height);
            sample = { color, image:c.toDataURL(), w:c.width*size, h:c.height*size };
            redraw();
          } catch { error.textContent = "Не удалось прочитать изображение."; }
        };
      }
      check.disabled = !available;
      check.closest("label")!.hidden = !available;
      check.onchange = () => { insert.textContent = check.checked ? "Сохранить и вставить" : "Вставить"; };
      insert.onclick = () => { if (sample && (!check.checked || save(sample))) void place(sample); };
      redraw();
    }
    show(0);
  });
}
