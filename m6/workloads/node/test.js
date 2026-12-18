const assert = require('node:assert'), fs = require('node:fs');
const out = JSON.parse(require('node:child_process').execFileSync('node', ['index.js']).toString());
assert.strictEqual(out.total, 6); assert.strictEqual(out.ext.length, 12); assert.strictEqual(out.roundtrip, true);
fs.writeFileSync('result.txt', `total ${out.total}\nrows_sha256 ${out.rows}\next ${out.ext}\nroundtrip ${out.roundtrip}\n`);
console.log('NODE OK', out.total);
