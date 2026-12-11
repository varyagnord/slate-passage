import { createHash, randomUUID } from 'node:crypto';
import { mkdir, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises';
import { extname, join, relative, resolve } from 'node:path';

const root = resolve('crates/templates/static');
const manifest = {};
const extensions = new Set(['.avif', '.css', '.gif', '.ico', '.jpeg', '.jpg', '.js', '.png', '.svg', '.wasm', '.webp', '.woff2']);
const stylesheet = 'css/app.generated.css';

async function publish(path, bytes) {
  const contents = Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes);
  const digest = createHash('sha256').update(contents).digest('hex').slice(0, 24);
  const versioned = join('v', digest, path);
  const target = join(root, versioned);
  const current = await readFile(target).catch(error => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!current?.equals(contents)) {
    await mkdir(join(target, '..'), { recursive: true });
    const temporary = join(target, '..', `.fingerprint-${randomUUID()}`);
    try {
      await writeFile(temporary, contents, { flag: 'wx' });
      await rename(temporary, target);
    } finally {
      await rm(temporary, { force: true });
    }
  }
  manifest[`/static/${path}`] = `/static/${versioned}`;
}

async function fingerprint(directory) {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    if (entry.name.startsWith('.') || (directory === root && entry.name === 'v')) continue;
    const source = join(directory, entry.name);
    if (entry.isDirectory()) {
      await fingerprint(source);
      continue;
    }
    const path = relative(root, source);
    if (!entry.isFile() || !extensions.has(extname(entry.name)) || path === stylesheet
        || entry.name === 'app.css' || entry.name === 'fonts.css') continue;
    await publish(path, await readFile(source));
  }
}

await fingerprint(root);
const css = await readFile(join(root, stylesheet), 'utf8');
const versionedCss = css.replace(/\/static\/fonts\/[\w.-]+\.woff2/g, path => manifest[path] ?? path);
await publish(stylesheet, versionedCss);
const temporary = join(root, `.asset-manifest-${randomUUID()}`);
await writeFile(temporary, JSON.stringify(manifest));
await rename(temporary, join(root, '.asset-manifest.json'));
