import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { codecs } from '../precompress-assets.mjs';

const root = await mkdtemp(join(tmpdir(), 'miro-assets-'));
const cache = join(root, 'cache');
const exe = fileURLToPath(new URL('../precompress-assets.mjs', import.meta.url));
try {
  for (const run of ['cold', 'warm', 'repair', 'changed']) {
    const dir = join(root, run);
    await mkdir(dir);
    const input = Buffer.from((run === 'changed' ? 'b{}' : 'a{}').repeat(4096));
    if (run === 'repair') {
      for (const key of await readdir(cache)) await writeFile(join(cache, key), 'corrupt');
    }
    const files = ['main.css', 'fingerprinted.css'].map(name => join(dir, name));
    for (const file of files) await writeFile(file, input);
    execFileSync(process.execPath, [exe, dir], {env: {...process.env, MIRO_ASSET_CACHE: cache}});
    for (const file of files) {
      for (const codec of Object.values(codecs)) {
        const bytes = await readFile(file + codec.extension);
        assert.deepEqual(codec.decode(bytes), input);
      }
    }
    assert.equal((await readdir(cache)).length, run === 'changed' ? 6 : 3);
  }
} finally {
  await rm(root, {recursive: true});
}
