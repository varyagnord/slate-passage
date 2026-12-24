import { packageFiles } from "../../scripts/import-manifest.mjs";
let engine;
self.onmessage = async ({ data: { blob, mode } }) => {
  const start = performance.now();
  try {
    let pkg,
      memory = 0;
    if (mode === "wasm") {
      engine ??= (await WebAssembly.instantiateStreaming(fetch("/zip.wasm")))
        .instance.exports;
      if (blob.size > 33554432) throw Error("limit");
      const ptr = engine.reserve(blob.size);
      new Uint8Array(engine.memory.buffer, ptr, blob.size).set(
        new Uint8Array(await blob.arrayBuffer()),
      );
      const len = engine.analyze();
      if (!len) throw Error("invalid");
      memory = engine.memory.buffer.byteLength;
      const out = new Uint8Array(engine.memory.buffer, engine.result(), len),
        end = out.indexOf(0);
      pkg = JSON.parse(new TextDecoder().decode(out.subarray(0, end)));
      pkg.bytes = out.slice(end + 1);
    } else pkg = await packageFiles(blob, mode === "baseline" ? 4096 : 65536);
    self.postMessage({ pkg, ms: performance.now() - start, memory }, [
      pkg.bytes.buffer,
    ]);
  } catch (e) {
    self.postMessage({ error: String(e) });
  }
};
