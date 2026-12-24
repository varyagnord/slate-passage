import { availableParallelism } from 'node:os';
import { createReadStream, createWriteStream, readFileSync, watch } from 'node:fs';
import { readFile, mkdir, readdir, rename, rm, stat, utimes, writeFile } from 'node:fs/promises';
import { createHash, randomUUID } from 'node:crypto';
import { basename, dirname, extname, join, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import * as zlib from 'node:zlib';

const extensions = new Set(
  readFileSync(new URL('./compressible-extensions.txt', import.meta.url), 'utf8').trim().split('\n'),
);
const minimumSize = 256;
const temporaryPrefix = '.precompress-';

export const codecs = {
  gzip: {
    extension: '.gz', level: 9, create: zlib.createGzip,
    encode: zlib.gzipSync, decode: zlib.gunzipSync,
    options: level => ({ level }),
  },
  br: {
    extension: '.br', level: 11, create: zlib.createBrotliCompress,
    encode: zlib.brotliCompressSync, decode: zlib.brotliDecompressSync,
    options: level => ({ params: { [zlib.constants.BROTLI_PARAM_QUALITY]: level } }),
  },
  zstd: {
    extension: '.zst', level: 19, create: zlib.createZstdCompress,
    encode: zlib.zstdCompressSync, decode: zlib.zstdDecompressSync,
    options: level => ({
      params: {
        [zlib.constants.ZSTD_c_compressionLevel]: level,
        [zlib.constants.ZSTD_c_windowLog]: 23,
      },
    }),
  },
};

export function isCompressible(path) {
  return extensions.has(extname(path).slice(1).toLowerCase());
}

function isSidecar(path) {
  const extension = extname(path);
  return Object.values(codecs).some(codec => codec.extension === extension)
    && isCompressible(path.slice(0, -extension.length));
}

async function metadata(path) {
  try {
    return await stat(path, { bigint: true });
  } catch (error) {
    if (error.code === 'ENOENT') return undefined;
    throw error;
  }
}

function sameFile(previous, current) {
  return current && previous.ino === current.ino && previous.size === current.size
    && previous.mtimeNs === current.mtimeNs && previous.ctimeNs === current.ctimeNs;
}

// Use a BuildKit cache outside the public directory. Identical hashed and
// unversioned assets share one encoder job. A cache miss is always recoverable.
const cacheDir = process.env.MIRO_ASSET_CACHE;
const pending = new Map();

async function encodeFile(path, original, codec, temporary) {
  const stream = () => pipeline(
    createReadStream(path),
    codec.create(codec.options(codec.level)),
    createWriteStream(temporary, { flags: 'wx' }),
  );
  if (!cacheDir || original.size > 8n * 1024n * 1024n) return stream();
  const raw = await readFile(path);
  const digest = createHash('sha256')
    .update(JSON.stringify([process.version, codec.extension, codec.options(codec.level)]))
    .update(raw).digest('hex');
  const cached = join(cacheDir, digest);
  if (pending.has(digest)) await pending.get(digest);
  const job = (async () => {
    let hit;
    try {
      const file = await metadata(cached);
      if (file && file.size <= original.size + 65536n) {
        const bytes = await readFile(cached);
        if (codec.decode(bytes, { maxOutputLength: raw.length }).equals(raw)) hit = bytes;
      }
    } catch { /* An incomplete entry is replaced below. */ }
    if (hit) return writeFile(temporary, hit, { flag: 'wx' });
    await stream();
    const partial = cached + '.' + randomUUID();
    try {
      await writeFile(partial, await readFile(temporary), { flag: 'wx' });
      await rename(partial, cached);
    } catch {
      await rm(partial, { force: true }).catch(() => {});
    }
  })();
  pending.set(digest, job);
  try { await job; } finally { pending.delete(digest); }
}

async function compressFile(path, original, codec) {
  const output = path + codec.extension;
  const compressed = await metadata(output);
  const stamp = original.mtimeNs / 1_000_000n;
  if (compressed && compressed.mtimeNs / 1_000_000n === stamp) return false;

  if (original.size < minimumSize) {
    await rm(output, { force: true });
    return false;
  }

  const temporary = join(dirname(path), temporaryPrefix + randomUUID());
  try {
    await encodeFile(path, original, codec, temporary);

    if (!sameFile(original, await metadata(path))) return false;

    const encoded = await stat(temporary, { bigint: true });
    if (encoded.size * 100n > original.size * 95n || original.size - encoded.size < 32n) {
      await rm(output, { force: true });
      return false;
    }

    // ServeDir accepts a sidecar only when its timestamp matches the source to a millisecond.
    await utimes(temporary, new Date(), (Number(stamp) + 0.5) / 1000);
    await rename(temporary, output);
    return true;
  } finally {
    await rm(temporary, { force: true });
  }
}

async function precompress(root, seen) {
  let written = 0;
  const present = new Set();
  const jobs = [];
  async function walk(directory) {
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      if (entry.name.startsWith('.')) continue;
      const path = join(directory, entry.name);
      try {
        if (entry.isDirectory()) {
          await walk(path);
        } else if (entry.isFile() && isCompressible(path)) {
          present.add(path);
          const original = await metadata(path);
          if (!original || sameFile(original, seen.get(path))) continue;
          jobs.push({path,original});
        } else if (entry.isFile() && isSidecar(path)) {
          const source = path.slice(0, -extname(path).length);
          if (!await metadata(source)) await rm(path, { force: true });
        }
      } catch (error) {
        if (error.code !== 'ENOENT') throw error;
      }
    }
  }

  await walk(root);
  // Start the large assets first. Bound concurrent Brotli/Zstd work by both
  // CPU affinity and memory available inside the build container.
  const limit=Math.max(1,Math.min(availableParallelism(), Number(process.env.UV_THREADPOOL_SIZE)||4,
    Math.floor(process.availableMemory()/(256*1024*1024))));
  jobs.sort((a,b)=>Number(a.original.size-b.original.size));
  async function run(){
    while(jobs.length){
      const {path,original}=jobs.pop();
      try{
        for(const codec of Object.values(codecs)){
          if(await compressFile(path,original,codec))written++;
        }
        if(sameFile(original,await metadata(path)))seen.set(path,original);
      }catch(error){if(error.code!=='ENOENT')throw error}
    }
  }
  await Promise.all(Array.from({length:Math.min(limit,jobs.length)},run));
  for (const path of seen.keys()) if (!present.has(path)) seen.delete(path);
  return written;
}

async function main() {
  const args = process.argv.slice(2);
  const watching = args[0] === '--watch';
  if (watching) args.shift();
  if (args.length > 1 || args[0]?.startsWith('-')) {
    throw new Error('Usage: node scripts/precompress-assets.mjs [--watch] [directory]');
  }
  const root = resolve(args[0] ?? 'crates/templates/static');
  if (cacheDir) {
    if (resolve(cacheDir) === root || resolve(cacheDir).startsWith(root + '/')) {
      throw new Error('MIRO_ASSET_CACHE must be outside the public directory');
    }
    await mkdir(cacheDir, { recursive: true });
  }
  const seen = new Map();

  if (!watching) {
    console.log(`Generated ${await precompress(root, seen)} compressed assets in ${root}`);
    return;
  }

  await mkdir(root, { recursive: true });
  const readyFile = process.env.ASSET_READY_FILE;
  if (readyFile) await rm(readyFile, { force: true });
  let timer;
  let running = false;
  let pending = true;
  const watcher = watch(root, { recursive: true }, (_event, file) => {
    if (file && (basename(file).startsWith(temporaryPrefix) || isSidecar(file))) return;
    schedule();
  });
  const fallback = setInterval(() => {
    if (!running) schedule();
  }, 2_000);

  function schedule() {
    pending = true;
    clearTimeout(timer);
    timer = setTimeout(() => scan().catch(error => console.error(error)), 150);
  }

  async function scan() {
    if (running) return;
    running = true;
    try {
      while (pending) {
        pending = false;
        const count = await precompress(root, seen);
        if (count) console.log(`Generated ${count} compressed assets in ${root}`);
      }
    } finally {
      running = false;
    }
  }

  try {
    await scan();
    if (readyFile) await writeFile(readyFile, '');
  } catch (error) {
    watcher.close();
    clearInterval(fallback);
    clearTimeout(timer);
    throw error;
  }
}

if (import.meta.main) await main();
