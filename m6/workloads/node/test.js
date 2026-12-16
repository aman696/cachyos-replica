const assert = require('node:assert');
const out = JSON.parse(require('node:child_process').execFileSync('node', ['index.js']).toString());
assert.strictEqual(out.total, 6); assert.strictEqual(out.ext.length, 12);
console.log('NODE OK', out.total);
