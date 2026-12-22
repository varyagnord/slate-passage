// Only the catalogue manifest is read. No archive member becomes a path or a URL.
import { Unzip, UnzipInflate } from 'fflate';
export async function manifest(blob) {
  if (blob.size > 32 * 1024 * 1024) throw Error('archive limit');
  const bytes = new Uint8Array(262144);
  let entries = 0,
    found = false,
    complete = false,
    size = 0;
  const unzip = new Unzip((file) => {
    if (++entries > 512) throw Error('entry limit');
    if (file.name !== 'manifest.json') return;
    if (found || file.originalSize > bytes.length || file.size > 524288)
      throw Error('manifest limit');
    found = true;
    file.ondata = (err, chunk, final) => {
      if (err || size + chunk.length > bytes.length)
        throw Error('manifest too large');
      bytes.set(chunk, size);
      size += chunk.length;
      complete = final;
    };
    file.start();
  });
  unzip.register(UnzipInflate);
  for (let offset = 0; offset < blob.size; offset += 4096) {
    const chunk = await blob.slice(offset, offset + 4096).arrayBuffer();
    unzip.push(new Uint8Array(chunk), offset + 4096 >= blob.size);
  }
  if (!complete || !size) throw Error('missing manifest');
  return bytes.subarray(0, size);
}
