// Local loopback lab. Use adb reverse tcp:18953 tcp:18953 for a connected test phone.
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { buildSync } from "esbuild";
import { zipSync, strToU8 } from "fflate";
const assets = {
  "/worker.js": [
    "text/javascript",
    buildSync({
      entryPoints: ["tools/zip-lab/worker.mjs"],
      bundle: true,
      minify: true,
      write: false,
    }).outputFiles[0].contents,
  ],
  "/zip.wasm": [
    "application/wasm",
    readFileSync(
      "tools/zip-lab/target/wasm32-unknown-unknown/release/miro_zip_lab.wasm",
    ),
  ],
  "/fixture": [
    "application/zip",
    zipSync(
      {
        "install.xml": strToU8("<modification>OCMOD</modification>"),
        ...Object.fromEntries(
          Array.from({ length: 1000 }, (_, i) => [
            "upload/file" + i,
            new Uint8Array(4096),
          ]),
        ),
      },
      { level: 0 },
    ),
  ],
};
for (const name of [
  "avif-mt.wasm",
  "avif-mt.js",
  "avif-thread.js",
  "media-avif.js",
  "avif_enc.wasm",
]) {
  const path = "/static/image-editor/" + name;
  assets[path] = [
    name.endsWith(".wasm") ? "application/wasm" : "text/javascript",
    readFileSync("crates/templates" + path),
  ];
}
async function bench() {
  const report = async (data) => {
    document.querySelector("pre").textContent += JSON.stringify(data) + "\n";
    await fetch("/report", { method: "POST", body: JSON.stringify(data) });
  };
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const blob = await (await fetch("/fixture")).blob();
  const run = (w, data) =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        w.terminate();
        reject(Error("timeout"));
      }, 30000);
      w.onmessage = (e) => {
        if (e.data?.initialized) return;
        clearTimeout(timer);
        resolve(e.data);
      };
      w.onerror = (e) => {
        clearTimeout(timer);
        reject(Error(e.message || "worker"));
      };
      w.postMessage(data);
    });
  const sample = async () => {
    if (!performance.measureUserAgentSpecificMemory) return null;
    return Promise.race([
      performance
        .measureUserAgentSpecificMemory()
        .then((m) => m.bytes)
        .catch(() => null),
      sleep(2200).then(() => null),
    ]);
  };
  await report({
    cores: navigator.hardwareConcurrency,
    isolated: crossOriginIsolated,
    deviceMemory: navigator.deviceMemory,
  });
  const modes =
    location.search === "?media"
      ? []
      : location.search === "?quick"
        ? ["baseline", "chunk", "wasm"]
        : ["baseline", "chunk", "wasm", "wasm", "chunk"];
  for (const mode of modes) {
    await report({ start: mode });
    await sleep(1000);
    const start = performance.now(),
      w = new Worker("/worker.js", { type: "module" }),
      times = [];
    let memory, cold;
    try {
      const count =
        mode === "baseline" ? 8 : location.search === "?quick" ? 16 : 120;
      for (let i = 0; i < count; i++) {
        const r = await run(w, { blob, mode });
        if (
          r.error ||
          r.pkg?.entries.length !== 1001 ||
          new TextDecoder().decode(r.pkg.bytes) !==
            "<modification>OCMOD</modification>"
        )
          throw Error("wrong archive result");
        if (!i) cold = performance.now() - start;
        else times.push(r.ms);
        memory = r.memory;
      }
      const elapsed = performance.now() - start;
      await report({
        mode,
        count,
        elapsed,
        cold,
        p50: times.sort((a, b) => a - b)[times.length >> 1],
        linearMemory: memory,
        pageBytes: await sample(),
      });
    } finally {
      w.terminate();
    }
  }
  const dir = "/static/image-editor/",
    c = document.createElement("canvas");
  c.width = 1280;
  c.height = 720;
  const ctx = c.getContext("2d");
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, c.width, c.height);
  ctx.fillStyle = "#193374";
  ctx.font = "20px sans-serif";
  for (let i = 0; i < 26; i++)
    ctx.fillText("OpenCart · Номер заказа 12345 · Тест " + i, 15, 28 * i + 23);
  const file = await new Promise((r) => c.toBlob(r));
  for (const mt of [false, true]) {
    const w = new Worker(dir + "media-avif.js", { type: "module" });
    const results = [];
    try {
      for (let i = 0; i < 4; i++) {
        const t = performance.now();
        const img = await run(w, {
          file,
          privateShot: true,
          wasmUrl: dir + "avif_enc.wasm",
          parallel: mt
            ? {
                module: dir + "avif-mt.js",
                worker: dir + "avif-thread.js",
                wasm: dir + "avif-mt.wasm",
              }
            : null,
        });
        if (!img) throw Error("no output");
        const b = await createImageBitmap(img);
        if (b.width !== 1280 || b.height !== 720) throw Error("size");
        b.close();
        results.push([Math.round(performance.now() - t), img.size]);
      }
      await report({ mt, results });
    } catch (e) {
      await report({ mt, error: String(e) });
    } finally {
      w.terminate();
    }
  }
  const gpu = await navigator.gpu?.requestAdapter().catch(() => null);
  if (gpu)
    try {
      const device = await gpu.requestDevice(),
        size = 1024 * 1024 * 4;
      const out = device.createBuffer({
        size,
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC,
      });
      const read = device.createBuffer({
        size,
        usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
      });
      const start = performance.now();
      const module = device.createShaderModule({
        code: "@group(0) @binding(0) var<storage,read_write> out:array<u32>; @compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id:vec3<u32>){out[id.x]=id.x*3u;}",
      });
      const pipe = await device.createComputePipelineAsync({
        layout: "auto",
        compute: { module, entryPoint: "main" },
      });
      const encoder = device.createCommandEncoder(),
        pass = encoder.beginComputePass();
      pass.setPipeline(pipe);
      pass.setBindGroup(
        0,
        device.createBindGroup({
          layout: pipe.getBindGroupLayout(0),
          entries: [{ binding: 0, resource: { buffer: out } }],
        }),
      );
      pass.dispatchWorkgroups(size / 256);
      pass.end();
      encoder.copyBufferToBuffer(out, 0, read, 0, size);
      device.queue.submit([encoder.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      const a = new Uint32Array(read.getMappedRange());
      await report({
        computeMs: performance.now() - start,
        correct: a.every((x, i) => x === i * 3),
      });
      read.unmap();
      device.destroy();
    } catch (e) {
      await report({ computeError: String(e) });
    }
  await report({
    webgpu: !!gpu,
    simd: WebAssembly.validate(
      new Uint8Array([
        0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 10,
        1, 8, 0, 65, 0, 253, 15, 253, 98, 11,
      ]),
    ),
    done: true,
  });
  document.querySelector("h2").textContent = "Готово · вкладку можно закрыть";
}
assets["/"] = [
  "text/html",
  '<!doctype html><meta charset=utf-8><meta name="viewport" content="width=device-width"><h2>Мир OpenCart · Проверка браузера</h2><pre style="white-space:pre-wrap;overflow-wrap:anywhere"></pre><script>(' +
    bench.toString() +
    ')().catch(e=>fetch("/report",{method:"POST",body:JSON.stringify({error:String(e)})}))</script>',
];
createServer((req, res) => {
  if (req.headers.host !== "127.0.0.1:18953") return res.writeHead(403).end();
  if (
    req.url === "/report" &&
    req.method === "POST" &&
    req.headers.origin === "http://127.0.0.1:18953"
  ) {
    let b = "";
    req.on("data", (x) => {
      if (b.length < 2048) b += x;
    });
    req.on("end", () => {
      console.log(Date.now(), JSON.stringify(b.slice(0, 2048)));
      res.end("ok");
    });
    return;
  }
  const a = assets[req.url.split("?")[0]];
  if (!Array.isArray(a)) return res.writeHead(404).end();
  res.writeHead(200, {
    "Content-Type": a[0],
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    "Cache-Control": "no-store",
  });
  res.end(a[1]);
}).listen(18953, "127.0.0.1");
