import { build } from 'esbuild';
import { copyFile, mkdir } from 'node:fs/promises';
import { join } from 'node:path';

const outdir = 'crates/templates/static/image-editor';
await mkdir(outdir, { recursive: true });
await build({
  entryPoints: ['scripts/exchange-brief.mjs', 'scripts/media-editor.mjs', 'scripts/media-avif.mjs'],
  outdir, bundle: true, minify: true, format: 'esm', target: 'es2022',
});
await copyFile(
  'node_modules/@jsquash/avif/codec/enc/avif_enc.wasm',
  join(outdir, 'avif_enc.wasm'),
);
for (const name of ['pdf', 'pdf.worker']) {
  await copyFile(`node_modules/pdfjs-dist/build/${name}.min.mjs`, join(outdir, name+'.js'));
}
