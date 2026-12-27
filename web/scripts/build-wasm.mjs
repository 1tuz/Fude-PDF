// Builds the Rust engine to WebAssembly and generates the JS glue.
// Usage: node scripts/build-wasm.mjs [--debug]
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, renameSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const web = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const root = resolve(web, "..");
// The toolchain that has the wasm32 target; `rustc` must come from the same one.
const toolchain = join(process.env.HOME, ".rustup/toolchains/stable-aarch64-apple-darwin/bin");
const cargo = existsSync(join(toolchain, "cargo")) ? join(toolchain, "cargo") : "cargo";
const env = cargo === "cargo" ? process.env : { ...process.env, PATH: `${toolchain}:${process.env.PATH}`, RUSTC: join(toolchain, "rustc") };
const debug = process.argv.includes("--debug");
const profile = debug ? "debug" : "release";
const target = join(root, "target/wasm32-unknown-unknown", profile);
const local = join(web, ".tools/wasm-bindgen-0.2.131-aarch64-apple-darwin/wasm-bindgen");
const bindgen = process.env.WASM_BINDGEN || (existsSync(local) ? local : "wasm-bindgen");
execFileSync(cargo, ["build", "--locked", "--target", "wasm32-unknown-unknown", "-p", "fude-wasm", ...(debug ? [] : ["--release"])], { cwd: root, stdio: "inherit", env });
for (const out of ["src/wasm", "src/wasm-node"]) {
  rmSync(join(web, out), { recursive: true, force: true });
  mkdirSync(join(web, out), { recursive: true });
}
execFileSync(bindgen, ["--target", "web", "--no-typescript", "--out-dir", "src/wasm", "--out-name", "fude", join(target, "fude_wasm.wasm")], { stdio: "inherit" });
// A Node build of the same module, used by the tests in web/tests.
execFileSync(bindgen, ["--target", "nodejs", "--no-typescript", "--out-dir", "src/wasm-node", "--out-name", "fude", join(target, "fude_wasm.wasm")], { stdio: "inherit" });
// The Node glue is CommonJS; the package is ESM, so it needs the `.cjs` extension.
renameSync(join(web, "src/wasm-node/fude.js"), join(web, "src/wasm-node/fude.cjs"));
console.log("wasm built");
