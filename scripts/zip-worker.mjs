import { packageFiles } from "./import-manifest.mjs";
self.onmessage = async ({ data }) => {
  try {
    const pkg = await packageFiles(data);
    self.postMessage(pkg, [pkg.bytes.buffer]);
  } catch (e) {
    self.postMessage({ error: e.message });
  }
};
