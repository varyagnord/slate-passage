import { deepStrictEqual } from 'node:assert';
import { readdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { performance } from 'node:perf_hooks';
import { codecs, isCompressible } from './precompress-assets.mjs';

const levels = { gzip: [1, 3, 6, 9], br: [1, 3, 5, 9, 11], zstd: [1, 3, 6, 12, 19, 22] };
const [pagesDirectory, assetsDirectory = 'crates/templates/static'] = process.argv.slice(2);
if (!pagesDirectory) throw new Error('Usage: node scripts/bench-compression.mjs <html-corpus> [asset-directory]');

async function corpus(directory) {
  const files = await readdir(directory, { recursive: true, withFileTypes: true });
  return Promise.all(files.filter(file => file.isFile() && isCompressible(file.name))
    .sort((a, b) => a.name.localeCompare(b.name))
    .map(file => readFile(join(file.parentPath, file.name))));
}

function measure(run, iterations, rounds = 7) {
  run();
  const elapsed = [];
  for (let round = 0; round < rounds; round++) {
    const start = performance.now();
    for (let i = 0; i < iterations; i++) run();
    elapsed.push((performance.now() - start) / iterations);
  }
  elapsed.sort((a, b) => a - b);
  return elapsed[Math.floor(rounds / 2)];
}

console.log(`# Node ${process.version}; zlib ${process.versions.zlib}; Brotli ${process.versions.brotli}; Zstd ${process.versions.zstd}`);
console.log('corpus\tcodec\tlevel\tbytes\t% original\tencode ms\tencode MiB/s\tdecode MiB/s');
for (const [label, directory] of [['html', pagesDirectory], ['assets', assetsDirectory]]) {
  const sources = await corpus(directory);
  if (!sources.length) throw new Error(`Empty corpus: ${directory}`);
  const size = sources.reduce((sum, source) => sum + source.length, 0);
  const mib = size / (1024 * 1024);
  console.log(`# ${label}: ${sources.length} files, ${size} bytes`);
  for (const [name, codec] of Object.entries(codecs)) {
    for (const level of levels[name]) {
      const options = codec.options(level);
      const encode = () => sources.map(source => codec.encode(source, options));
      const encoded = encode();
      const decode = () => encoded.map(source => codec.decode(source));
      deepStrictEqual(decode(), sources);
      const bytes = encoded.reduce((sum, source) => sum + source.length, 0);
      const encodingTime = measure(encode, level >= 9 && name !== 'gzip' ? 1 : 15);
      const decodingTime = measure(decode, 30);
      console.log([label, name, level, bytes, (100 * bytes / size).toFixed(2),
        encodingTime.toFixed(3), (1000 * mib / encodingTime).toFixed(1), (1000 * mib / decodingTime).toFixed(1)].join('\t'));
    }
  }
}
