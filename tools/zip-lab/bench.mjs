import { createRequire } from "node:module";
import { zipSync, strToU8 } from "fflate";
import { build } from "esbuild";
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
const { chromium } = createRequire(import.meta.url)("playwright");
const js = (
  await build({
    entryPoints: ["tools/zip-lab/worker.mjs"],
    bundle: true,
    minify: true,
    write: false,
  })
).outputFiles[0].contents;
const wasm = readFileSync(
  "tools/zip-lab/target/wasm32-unknown-unknown/release/miro_zip_lab.wasm",
);
const zip = zipSync(
  {
    "install.xml": strToU8("<modification>OCMOD</modification>"),
    ...Object.fromEntries(
      Array.from({ length: 1000 }, (_, i) => [
        "upload/file" + i,
        new Uint8Array(4096),
      ]),
    ),
  },
  { level: Number(process.env.ZIP_LEVEL || 0) },
);
const server = createServer((req, res) => {
  const [mime, body] = {
    "/zip.wasm": ["application/wasm", wasm],
    "/worker": ["text/javascript", js],
    "/zip": ["application/zip", zip],
  }[req.url] || ["text/html", "OK"];
  res.writeHead(200, { "Content-Type": mime, "Cache-Control": "no-store" });
  res.end(body);
}).listen(0, "127.0.0.1");
const browser = await chromium.launch({ executablePath: process.env.CHROME });
try {
  for (const slow of [false, true]) {
    const page = await browser.newPage({
      viewport: slow
        ? { width: 360, height: 800 }
        : { width: 1400, height: 900 },
    });
    await page.goto("http://127.0.0.1:" + server.address().port);
    await page.evaluate(
      async () => (window.blob = await (await fetch("/zip")).blob()),
    );
    if (slow) {
      const c = await page.context().newCDPSession(page);
      await c.send("Emulation.setCPUThrottlingRate", { rate: 4 });
      await c.send("Network.emulateNetworkConditions", {
        offline: false,
        latency: 150,
        downloadThroughput: 125000,
        uploadThroughput: 62500,
      });
    }
    for (const mode of ["baseline", "chunk", "wasm"]) {
      console.log({
        slow,
        mode,
        zip: zip.length,
        wasm: wasm.length,
        ...(await page.evaluate(async (mode) => {
          const start = performance.now(),
            w = new Worker("/worker"),
            runs = [];
          let cold, memory;
          try {
            for (let i = 0; i < 8; i++) {
              const r = await new Promise((ok, no) => {
                w.onmessage = (e) => ok(e.data);
                w.onerror = no;
                w.postMessage({ blob, mode });
              });
              if (
                r.error ||
                r.pkg.entries.length !== 1001 ||
                r.pkg.kind !== "ocmod_xml" ||
                new TextDecoder().decode(r.pkg.bytes) !==
                  "<modification>OCMOD</modification>"
              )
                throw Error(r.error || "mismatch");
              if (!i) cold = performance.now() - start;
              else runs.push(r.ms);
              memory = r.memory;
            }
            return { cold, p50: runs.sort((a, b) => a - b)[3], memory };
          } finally {
            w.terminate();
          }
        }, mode)),
      });
    }
    await page.close();
  }
} finally {
  await browser.close();
  server.close();
}
