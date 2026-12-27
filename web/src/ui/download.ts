// Getting files out of the application: a saved download, the system share sheet and
// printing. Everything stays on the device; the browser only offers what it supports.
import { saveBlob } from "./dom";

export interface OutgoingFile {
  bytes: Uint8Array | Blob;
  name: string;
  mime: string;
}

/** Downloads a file; the browser may ask where to put it. */
export function saveFile(file: OutgoingFile): void {
  saveBlob(file.bytes, file.name, file.mime);
}

export function canShareFiles(): boolean {
  return typeof navigator.share === "function" && typeof navigator.canShare === "function";
}

/** Offers the files to another app chosen by the user; `false` when the system cannot. */
export async function shareFiles(files: OutgoingFile[], title: string): Promise<boolean> {
  if (!canShareFiles()) return false;
  const data = {
    files: files.map((file) => new File([file.bytes instanceof Blob ? file.bytes : (file.bytes.buffer.slice(file.bytes.byteOffset, file.bytes.byteOffset + file.bytes.byteLength) as ArrayBuffer)], file.name, { type: file.mime })),
    title,
  };
  try {
    if (!navigator.canShare(data)) return false;
    await navigator.share(data);
    return true;
  } catch (error) {
    // Sharing cancelled by the user is not a failure of the application.
    if (error instanceof DOMException && error.name === "AbortError") return true;
    return false;
  }
}

/** Prints pages given as images in a separate window the browser prints natively. */
export async function printImages(images: Blob[], title: string): Promise<boolean> {
  const frame = document.createElement("iframe");
  frame.style.cssText = "position:fixed;left:-10000px;top:0;width:800px;height:1100px;border:0";
  frame.title = title;
  document.body.append(frame);
  const writer = frame.contentWindow;
  if (!writer) { frame.remove(); return false; }
  const urls = images.map(image => URL.createObjectURL(image));
  const cleanup = () => { frame.remove(); urls.forEach(url => URL.revokeObjectURL(url)); };
  try {
    writer.document.title = title;
    writer.document.head.insertAdjacentHTML("beforeend", "<style>@page{margin:0}body{margin:0}img{display:block;width:100vw;height:100vh;object-fit:contain;break-after:page}img:last-child{break-after:auto}</style>");
    await Promise.all(urls.map(url => {
      const image = writer.document.createElement("img");
      image.src = url;
      writer.document.body.append(image);
      return image.decode();
    }));
    writer.addEventListener("afterprint", cleanup, {once:true});
    writer.print();
    window.setTimeout(cleanup, 300000);
    return true;
  } catch { cleanup(); return false; }
}
