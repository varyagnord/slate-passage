// Run from the project root with Playwright available on NODE_PATH.
const { chromium } = require("playwright"),
  { buildSync } = require("esbuild"),
  fs = require("node:fs");
(async () => {
  let code;
  const server = require("node:http")
    .createServer((req, res) => {
      res.setHeader(
        "content-type",
        req.url === "/" ? "text/html" : "text/javascript",
      );
      res.end(req.url === "/" ? "test" : code);
    })
    .listen(0, "127.0.0.1");
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  try {
    const page = await browser.newPage();
    await page.goto("http://127.0.0.1:" + server.address().port);
    const source = fs.readFileSync("scripts/media-avif.mjs", "utf8");
    for (const before of [true, false]) {
      const guard =
        "if (!native && !privateShot && file.size < 1024 * 1024) return self.postMessage(null);";
      if (!source.includes(guard)) throw Error("Missing guard");
      const contents = before
        ? source
            .replace(guard, "")
            .replace("const threaded=", guard + "\n      const threaded=")
        : source;
      const js = buildSync({
        stdin: { contents, resolveDir: process.cwd() },
        bundle: true,
        format: "esm",
        write: false,
      }).outputFiles[0].text;
      code = js;
      console.log(
        before ? "before" : "after",
        await page.evaluate(async (js) => {
          const c = new OffscreenCanvas(1920, 1080),
            ctx = c.getContext("2d");
          ctx.fillStyle = "blue";
          ctx.fillRect(0, 0, c.width, c.height);
          if (
            (await c.convertToBlob({ type: "image/avif" })).type ===
            "image/avif"
          )
            throw Error("requires nonnative AVIF");
          const file = await c.convertToBlob(),
            url = URL.createObjectURL(
              new Blob([js], { type: "text/javascript" }),
            ),
            w = new Worker("/w" + Date.now(), { type: "module" }),
            times = [];
          try {
            for (let i = 0; i < 16; i++) {
              const start = performance.now();
              const result = await new Promise((ok, no) => {
                w.onmessage = (e) => ok(e.data);
                w.onerror = no;
                w.postMessage({ file });
              });
              if (result !== null) throw Error("Unexpected image conversion");
              if (i) times.push(performance.now() - start);
            }
            return times.sort((a, b) => a - b)[7];
          } finally {
            w.terminate();
            URL.revokeObjectURL(url);
          }
        }, js),
      );
    }
  } finally {
    server.close();
    await browser.close();
  }
})();
