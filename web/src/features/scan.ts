import { createImagesPdf } from "../engine/client";
import { openDialog, openDocument, reportError } from "../state/actions";
import { detectEdges, project, validQuad, type Point } from "./scan-math";
import { registerAction, registerDialog } from "./registry";

type ScanPage = { source: HTMLCanvasElement; points: Point[] };
const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);
async function jpeg(canvas: HTMLCanvasElement): Promise<Uint8Array> {
  const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/jpeg", 0.94));
  if (!blob) throw new Error("Не удалось обработать изображение");
  return new Uint8Array(await blob.arrayBuffer());
}
function correct(page: ScanPage, mode: string): HTMLCanvasElement {
  const { source, points } = page;
  if (!validQuad(points)) throw new Error("Углы пересекаются или расположены слишком близко друг к другу");
  const width = Math.max(1, Math.round(Math.max(distance(points[0], points[1]), distance(points[3], points[2]))));
  const height = Math.max(1, Math.round(Math.max(distance(points[0], points[3]), distance(points[1], points[2]))));
  const src = source.getContext("2d")!.getImageData(0, 0, source.width, source.height).data;
  const result = document.createElement("canvas"); result.width = width; result.height = height;
  const ctx = result.getContext("2d")!, image = ctx.createImageData(width, height);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    const point = project(points, x / Math.max(1, width - 1), y / Math.max(1, height - 1));
    const sx = Math.max(0, Math.min(source.width - 1, Math.round(point.x))), sy = Math.max(0, Math.min(source.height - 1, Math.round(point.y)));
    const from = (sy * source.width + sx) * 4, to = (y * width + x) * 4;
    const gray = src[from] * 0.299 + src[from + 1] * 0.587 + src[from + 2] * 0.114;
    for (let c = 0; c < 3; c++) image.data[to + c] = mode === "color" ? src[from + c] : mode === "bw" ? (gray >= 150 ? 255 : 0) : gray;
    image.data[to + 3] = 255;
  }
  ctx.putImageData(image, 0, 0); return result;
}

export function register(): void {
  registerAction("scan", () => openDialog({ name: "scan" }));
  registerDialog("scan", (_dialog, handle) => {
    handle.setBody(`<p>Снимите страницу или добавьте фотографии. Проверьте найденные края: перетащите углы или задайте их координаты.</p><video hidden autoplay playsinline muted style="width:100%;max-height:30vh"></video><div class="row"><button type="button" data-camera>Включить камеру</button><button type="button" data-capture hidden disabled>Снять страницу</button><label>Добавить фото <input type="file" accept="image/*" multiple></label></div><p role="status">Страниц пока нет.</p><div data-pages></div><canvas data-preview style="width:100%;height:auto;touch-action:none"></canvas><div data-corners></div><label>Обработка <select><option value="color">Цвет</option><option value="gray">Оттенки серого</option><option value="bw">Чёрно-белый</option></select></label><div class="row"><button type="button" data-up>Выше</button><button type="button" data-down>Ниже</button><button type="button" data-remove>Удалить страницу</button><button type="button" class="primary" disabled>Создать PDF</button></div>`);
    const get = <T extends HTMLElement>(selector: string) => handle.root.querySelector<T>(selector)!;
    const video = get<HTMLVideoElement>("video"), start = get<HTMLButtonElement>("[data-camera]"), capture = get<HTMLButtonElement>("[data-capture]"), finish = get<HTMLButtonElement>(".primary"), preview = get<HTMLCanvasElement>("[data-preview]"), status = get<HTMLElement>('[role="status"]');
    const pages: ScanPage[] = []; let selected = 0, stream: MediaStream | null = null, closed = false, drag = -1;
    handle.signal.addEventListener("abort", () => { closed = true; stream?.getTracks().forEach((track) => track.stop()); }, { once: true });
    function render() {
      const page = pages[selected];
      get<HTMLElement>("[data-pages]").innerHTML = pages.map((_, i) => `<button type="button" data-index="${i}" aria-pressed="${i === selected}">Страница ${i + 1}</button>`).join("");
      get<HTMLElement>("[data-pages]").querySelectorAll<HTMLButtonElement>("button").forEach((b) => b.onclick = () => { selected = Number(b.dataset.index); render(); });
      finish.disabled = !page; get<HTMLButtonElement>("[data-up]").disabled = !page || selected === 0; get<HTMLButtonElement>("[data-down]").disabled = !page || selected === pages.length - 1; get<HTMLButtonElement>("[data-remove]").disabled = !page;
      finish.closest<HTMLElement>(".row")!.hidden = !page;
      get<HTMLSelectElement>("select").closest("label")!.hidden = !page;
      for (const key of ["[data-up]", "[data-down]"]) {
        const arrow = get<HTMLButtonElement>(key);
        arrow.hidden = arrow.disabled;
      }
      preview.hidden = !page;
      if (!page) { preview.width = 1; preview.height = 1; get<HTMLElement>("[data-corners]").replaceChildren(); status.textContent = "Страниц пока нет."; return; }
      status.textContent = `Страница ${selected + 1} из ${pages.length}. Проверьте углы.`;
      const scale = Math.min(1, 900 / Math.max(page.source.width, page.source.height));
      preview.width = Math.round(page.source.width * scale); preview.height = Math.round(page.source.height * scale);
      const ctx = preview.getContext("2d")!; ctx.drawImage(page.source, 0, 0, preview.width, preview.height);
      ctx.beginPath(); page.points.forEach((point, i) => i ? ctx.lineTo(point.x * scale, point.y * scale) : ctx.moveTo(point.x * scale, point.y * scale)); ctx.closePath(); ctx.strokeStyle = "#ed254b"; ctx.lineWidth = 3; ctx.stroke();
      for (const point of page.points) { ctx.beginPath(); ctx.arc(point.x * scale, point.y * scale, 8, 0, Math.PI * 2); ctx.fillStyle = "#ed254b"; ctx.fill(); }
      const corners = get<HTMLElement>("[data-corners]");
      corners.innerHTML = page.points.map((p, i) => `<label>${["Левый верхний", "Правый верхний", "Правый нижний", "Левый нижний"][i]} X <input type="number" min="0" max="100" step="0.1" data-point="${i}" data-axis="x" value="${(p.x / (page.source.width - 1) * 100).toFixed(1)}"></label><label>Y <input type="number" min="0" max="100" step="0.1" data-point="${i}" data-axis="y" value="${(p.y / (page.source.height - 1) * 100).toFixed(1)}"></label>`).join("");
      corners.querySelectorAll<HTMLInputElement>("input").forEach((input) => input.onchange = () => { const value = Number(input.value); if (!Number.isFinite(value)) return; const axis = input.dataset.axis as "x" | "y"; page.points[Number(input.dataset.point)][axis] = Math.max(0, Math.min(100, value)) / 100 * ((axis === "x" ? page.source.width : page.source.height) - 1); render(); });
    }
    async function add(source: CanvasImageSource, width: number, height: number) {
      if (width < 2 || height < 2) throw new Error("Изображение слишком маленькое");
      const scale = Math.min(1, 2400 / Math.max(width, height)), canvas = document.createElement("canvas"); canvas.width = Math.max(2, Math.round(width * scale)); canvas.height = Math.max(2, Math.round(height * scale));
      const context = canvas.getContext("2d")!; context.fillStyle = "white"; context.fillRect(0, 0, canvas.width, canvas.height); context.drawImage(source, 0, 0, canvas.width, canvas.height);
      const small = document.createElement("canvas"), factor = Math.min(1, 400 / Math.max(canvas.width, canvas.height)); small.width = Math.max(2, Math.round(canvas.width * factor)); small.height = Math.max(2, Math.round(canvas.height * factor)); const c = small.getContext("2d")!; c.drawImage(canvas, 0, 0, small.width, small.height);
      const points = detectEdges(c.getImageData(0, 0, small.width, small.height).data, small.width, small.height).map((p) => ({ x: p.x * (canvas.width - 1) / (small.width - 1), y: p.y * (canvas.height - 1) / (small.height - 1) }));
      pages.push({ source: canvas, points }); selected = pages.length - 1; render();
    }
    preview.onpointerdown = (event) => { const page = pages[selected]; if (!page) return; const box = preview.getBoundingClientRect(); const x = (event.clientX - box.left) / box.width * page.source.width, y = (event.clientY - box.top) / box.height * page.source.height; drag = page.points.findIndex((p) => distance(p, { x, y }) < 40 * page.source.width / box.width); if (drag >= 0) preview.setPointerCapture(event.pointerId); };
    preview.onpointermove = (event) => { if (drag < 0) return; const page = pages[selected], box = preview.getBoundingClientRect(); page.points[drag] = { x: Math.max(0, Math.min(page.source.width - 1, (event.clientX - box.left) / box.width * page.source.width)), y: Math.max(0, Math.min(page.source.height - 1, (event.clientY - box.top) / box.height * page.source.height)) }; render(); };
    preview.onpointerup = preview.onpointercancel = () => { drag = -1; };
    get<HTMLInputElement>('input[type="file"]').onchange = (event) => void (async () => { for (const file of Array.from((event.target as HTMLInputElement).files ?? [])) { try { const image = await createImageBitmap(file); try { await add(image, image.width, image.height); } finally { image.close(); } } catch (error) { reportError(error); } } (event.target as HTMLInputElement).value = ""; })();
    start.onclick = () => void (async () => { start.disabled = true; try { if (!navigator.mediaDevices?.getUserMedia) throw new Error("Камера недоступна в этом браузере или контексте"); const acquired = await navigator.mediaDevices.getUserMedia({ video: { facingMode: { ideal: "environment" } }, audio: false }); if (closed) { acquired.getTracks().forEach((track) => track.stop()); return; } stream = acquired; video.srcObject = stream; await video.play(); start.hidden = true; video.hidden = capture.hidden = capture.disabled = false; } catch (error) { reportError(error); start.disabled = false; } })();
    capture.onclick = () => void add(video, video.videoWidth, video.videoHeight).catch(reportError);
    get<HTMLButtonElement>("[data-up]").onclick = () => { [pages[selected - 1], pages[selected]] = [pages[selected], pages[selected - 1]]; selected--; render(); };
    get<HTMLButtonElement>("[data-down]").onclick = () => { [pages[selected + 1], pages[selected]] = [pages[selected], pages[selected + 1]]; selected++; render(); };
    get<HTMLButtonElement>("[data-remove]").onclick = () => { pages.splice(selected, 1); selected = Math.max(0, Math.min(selected, pages.length - 1)); render(); };
    finish.onclick = () => void (async () => { finish.disabled = true; try { const mode = get<HTMLSelectElement>("select").value; const images: Uint8Array[] = []; for (const page of pages) { status.textContent = `Обработка ${images.length + 1} из ${pages.length}…`; await new Promise<void>((resolve) => setTimeout(resolve, 0)); images.push(await jpeg(correct(page, mode))); } const bytes = await createImagesPdf(images); handle.close(); await openDocument({ bytes, name: "Скан.pdf" }); } catch (error) { reportError(error); finish.disabled = false; } })();
    render();
  });
}
