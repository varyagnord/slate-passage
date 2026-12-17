import createEncoder from '@jsquash/avif/codec/enc/avif_enc.js';
import { defaultOptions } from '@jsquash/avif/meta.js';

self.onmessage = async ({ data: { file, wasmUrl, privateShot=false, quality=60, speed=5, maxSide=1920 } }) => {
  let bitmap;
  let decoded;
  try {
    bitmap = await createImageBitmap(file);
    if (bitmap.width * bitmap.height > (privateShot?12_000_000:4_000_000)) return self.postMessage(null);
    if (privateShot && (![quality,speed,maxSide].every(Number.isInteger) ||
        quality<30 || quality>100 || speed<4 || speed>10 || maxSide<640 || maxSide>3072)) return self.postMessage(null);
    const scale=privateShot?Math.min(1,maxSide/Math.max(bitmap.width,bitmap.height),Math.sqrt(6000000/(bitmap.width*bitmap.height))):1;
    const canvas = new OffscreenCanvas(Math.max(1,Math.round(bitmap.width*scale)), Math.max(1,Math.round(bitmap.height*scale)));
    const context = canvas.getContext('2d', { willReadFrequently: true });
    context.imageSmoothingQuality="high";context.drawImage(bitmap, 0, 0,canvas.width,canvas.height);
    const reference = context.getImageData(0, 0, canvas.width, canvas.height).data;
    const probeCanvas = new OffscreenCanvas(2, 2);
    probeCanvas.getContext('2d').fillRect(0, 0, 2, 2);
    // Native canvas encoders cannot set the AV1 speed parameter.
    const probe = !privateShot && await probeCanvas.convertToBlob({ type: 'image/avif', quality: 1 });
    let candidate;
    if (probe && probe.type === 'image/avif') {
      candidate = await canvas.convertToBlob({ type: 'image/avif', quality: 1 });
      if (candidate.type !== 'image/avif') return self.postMessage(null);
    } else {
      // The compressed encoder itself costs about 0.8 MiB on a cold connection.
      if (!privateShot && file.size < 1024 * 1024) return self.postMessage(null);
      const encoder = await createEncoder({ locateFile: () => wasmUrl });
      const bytes = encoder.encode(new Uint8Array(reference.buffer), canvas.width, canvas.height, {
        ...defaultOptions, speed: privateShot?speed:9, subsample: 3, lossless: !privateShot, quality: privateShot?quality:100, qualityAlpha: -1,
      });
      if (!bytes) return self.postMessage(null);
      candidate = new Blob([bytes], { type: 'image/avif' });
    }
    if (!privateShot && candidate.size >= file.size) return self.postMessage(null);
    decoded = await createImageBitmap(candidate);
    if (decoded.width !== canvas.width || decoded.height !== canvas.height) return self.postMessage(null);
    if(privateShot)return self.postMessage(candidate);
    context.clearRect(0, 0, bitmap.width, bitmap.height);
    context.drawImage(decoded, 0, 0);
    const roundtrip = context.getImageData(0, 0, canvas.width, canvas.height).data;
    self.postMessage(reference.every((byte, index) => byte === roundtrip[index]) ? candidate : null);
  } catch {
    self.postMessage(null);
  } finally {
    bitmap?.close();
    decoded?.close();
  }
};
