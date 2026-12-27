import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import * as nodeModule from "node:module";

test("cancelled worker restores image registry before replaying commands", { skip: !nodeModule.stripTypeScriptTypes }, async () => {
  const source = await readFile(new URL("../src/engine/client.ts", import.meta.url), "utf8");
  const types = `data:text/javascript,${encodeURIComponent('export const isEngineError = () => false;')}`;
  const code = nodeModule.stripTypeScriptTypes(source, { mode: "strip" }).replace('"./types"', JSON.stringify(types));
  const { EngineClient } = await import(`data:text/javascript,${encodeURIComponent(code)}`);
  const workers = [];
  class FakeWorker {
    calls = [];
    images = [];
    postMessage({ id, method, payload }) {
      this.calls.push(method);
      if (method === "view" && workers.length === 1) return;
      let value = {};
      if (method === "addImage") { value = this.images.length; this.images.push([...new Uint8Array(payload.bytes)]); }
      if (method === "apply") {
        assert.deepEqual(this.images[payload.operation.args.objects[0].src], [1, 2, 3]);
        value = { snapshot: {} };
      }
      queueMicrotask(() => this.onmessage({ data: { id, ok: true, value } }));
    }
    terminate() {}
  }
  const client = new EngineClient(() => { const worker = new FakeWorker(); workers.push(worker); return worker; });
  await client.open(new Uint8Array([9]));
  const src = await client.addImage(new Uint8Array([1, 2, 3]));
  await client.apply({ op: "addObjects", args: { pageId: 1, objects: [{ id: 0, kind: "image", src, x: 0, y: 0, w: 1, h: 1 }] } });
  const cancelled = client.view();
  client.cancel();
  await assert.rejects(cancelled, (error) => error.code === "cancelled");
  await client.view();
  assert.deepEqual(workers[1].calls, ["open", "addImage", "apply", "view"]);
  client.dispose();
});
