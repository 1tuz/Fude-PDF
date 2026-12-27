// Generate the notices using the same offline Cargo resolution as the WASM build.
import {execFileSync} from "node:child_process";
import {existsSync, readFileSync, readdirSync, writeFileSync} from "node:fs";
import {dirname, join} from "node:path";
const inventory = [
  "Fude PDF — third-party notices",
  "Includes build dependencies and optional npm platforms for completeness.",
  "Manrope, Prata — SIL OFL (fonts/). Lucide — see licenses/lucide-LICENSE.txt.",
  "PDF.js decoder notices are also in pdfjs/wasm/ and pdfjs/standard_fonts/.",
  "Tesseract rus/eng/jpn 4.0.0_best_int models — https://github.com/tesseract-ocr/tessdata_fast (Apache-2.0).",
];
const notices = new Map();
function add(label, license, dir) {
  if (!license) throw new Error("Missing license metadata for "+label);
  inventory.push(label+" — "+license);
  if (!existsSync(dir)) return;
  for (const entry of readdirSync(dir,{withFileTypes:true})) {
    if (!entry.isFile() || !/^(licen[cs]e|notice|copying)|\.license\.txt$/i.test(entry.name)) continue;
    const body = readFileSync(join(dir,entry.name),"utf8").trim();
    if (!body) continue;
    if (!notices.has(body)) notices.set(body, new Set());
    notices.get(body).add(label);
  }
}
const {packages} = JSON.parse(execFileSync("cargo",["metadata","--format-version","1","--offline","--filter-platform","wasm32-unknown-unknown"],{maxBuffer:10_000_000}));
for(const pkg of packages.filter(p=>p.source)) {
  const source = pkg.name === "alloc-stdlib" ? packages.find(p=>p.name==="alloc-no-stdlib" && p.repository===pkg.repository && p.license===pkg.license) : pkg;
  add(pkg.name+" "+pkg.version,pkg.license,dirname(source.manifest_path));
}
for(const [dir,pkg] of Object.entries(JSON.parse(readFileSync("package-lock.json","utf8")).packages)) {
  if (!dir || pkg.dev) continue;
  add(dir.slice("node_modules/".length)+" "+pkg.version,pkg.license,dir);
}
add("Tesseract.js worker","Apache-2.0","node_modules/tesseract.js/dist");
for (const [body,labels] of notices) inventory.push("\n--- "+[...labels].join(", ")+" ---\n\n"+body);
writeFileSync("public/licenses/dependencies.txt",inventory.join("\n")+"\n");
