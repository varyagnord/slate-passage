import createEncoder from '@jsquash/avif/codec/enc/avif_enc.js';
import { defaultOptions } from '@jsquash/avif/meta.js';

self.onmessage = async ({ data: { file, wasmUrl } }) => {
  let bitmap;
  let decoded;
  try {
    bitmap = await createImageBitmap(file);
    if (bitmap.width * bitmap.height > 4_000_000) return self.postMessage(null);
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    const context = canvas.getContext('2d', { willReadFrequently: true });
    context.drawImage(bitmap, 0, 0);
    const reference = context.getImageData(0, 0, bitmap.width, bitmap.height).data;
    const probeCanvas = new OffscreenCanvas(2, 2);
    probeCanvas.getContext('2d').fillRect(0, 0, 2, 2);
    const probe = await probeCanvas.convertToBlob({ type: 'image/avif', quality: 1 });
    let candidate;
    if (probe.type === 'image/avif') {
      candidate = await canvas.convertToBlob({ type: 'image/avif', quality: 1 });
      if (candidate.type !== 'image/avif') return self.postMessage(null);
    } else {
      // The compressed encoder itself costs about 0.8 MiB on a cold connection.
      if (file.size < 1024 * 1024) return self.postMessage(null);
      const encoder = await createEncoder({ locateFile: () => wasmUrl });
      const bytes = encoder.encode(new Uint8Array(reference.buffer), bitmap.width, bitmap.height, {
        ...defaultOptions, speed: 9, subsample: 3, lossless: true, quality: 100, qualityAlpha: -1,
      });
      if (!bytes) return self.postMessage(null);
      candidate = new Blob([bytes], { type: 'image/avif' });
    }
    if (candidate.size >= file.size) return self.postMessage(null);
    decoded = await createImageBitmap(candidate);
    if (decoded.width !== bitmap.width || decoded.height !== bitmap.height) return self.postMessage(null);
    context.clearRect(0, 0, bitmap.width, bitmap.height);
    context.drawImage(decoded, 0, 0);
    const roundtrip = context.getImageData(0, 0, bitmap.width, bitmap.height).data;
    self.postMessage(reference.every((byte, index) => byte === roundtrip[index]) ? candidate : null);
  } catch {
    self.postMessage(null);
  } finally {
    bitmap?.close();
    decoded?.close();
  }
};
