// Stream only the three root metadata files. Archive paths are hints, never destinations.
import { Unzip, UnzipInflate } from 'fflate';

const kinds = new Map([
  ['manifest.json', 'manifest'],
  ['install.json', 'oc4_json'],
  ['install.xml', 'ocmod_xml'],
]);
export async function packageFiles(blob, chunkSize = 65536) {
  if (blob.size > 32 * 1024 * 1024) throw Error('archive limit');
  const entries = [];
  const files = new Map();
  const unzip = new Unzip((file) => {
    if (entries.length >= 10000 || file.name.length > 1024) throw Error('entry limit');
    entries.push(file.name);
    const name = file.name.toLowerCase();
    if (!kinds.has(name)) return;
    if (files.has(name) || file.originalSize > 262144 || file.size > 524288)
      throw Error('metadata limit');
    const data = {bytes: new Uint8Array(262144), size: 0, complete: false};
    files.set(name, data);
    file.ondata = (err, chunk, final) => {
      if (err || data.size + chunk.length > data.bytes.length) throw Error('metadata too large');
      data.bytes.set(chunk, data.size);
      data.size += chunk.length;
      data.complete = final;
    };
    file.start();
  });
  unzip.register(UnzipInflate);
  for (let offset = 0; offset < blob.size; offset += chunkSize) {
    const chunk = await blob.slice(offset, offset + chunkSize).arrayBuffer();
    unzip.push(new Uint8Array(chunk), offset + chunkSize >= blob.size);
  }
  for (const [name, kind] of kinds) {
    const data = files.get(name);
    if (!data) continue;
    if (!data.complete || !data.size) throw Error('invalid metadata');
    return { kind, bytes: data.bytes.subarray(0, data.size), entries };
  }
  throw Error('missing metadata');
}
export async function manifest(blob) {
  const pkg = await packageFiles(blob);
  if (pkg.kind !== 'manifest') throw Error('missing manifest');
  return pkg.bytes;
}
