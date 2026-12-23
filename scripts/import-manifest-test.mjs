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
import { packageFiles } from './import-manifest.mjs';
for (const [name, kind] of [['install.json','oc4_json'],['install.xml','ocmod_xml']]) {
  const pkg = await packageFiles(zip({[name]:card,'upload/controller.php':card}));
  assert.equal(pkg.kind, kind);
  assert.deepEqual(pkg.bytes, card);
  assert.equal(pkg.entries.length, 2);
  await assert.rejects(packageFiles(zip({[name]:card,[name.toUpperCase()]:card})));
  await assert.rejects(packageFiles(zip({[name]:new Uint8Array(262145)})));
}
assert.equal((await packageFiles(zip({'install.xml':card,'manifest.json':card}))).kind,'manifest');
