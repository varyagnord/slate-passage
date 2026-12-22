import assert from 'node:assert/strict';
import { zipSync, strToU8 } from 'fflate';
import { manifest } from './import-manifest.mjs';
const zip = (rows) => new Blob([zipSync(rows)]);
const card = strToU8('{"modules":[]}');
assert.deepEqual(
  await manifest(
    zip({ 'manifest.json': card, 'files/a.zip': new Uint8Array(1024000) }),
  ),
  card,
);
await assert.rejects(manifest(zip({ '../manifest.json': card })));
await assert.rejects(
  manifest(zip({ 'manifest.json': new Uint8Array(262145) })),
);
await assert.rejects(manifest(new Blob(['bad'])));
