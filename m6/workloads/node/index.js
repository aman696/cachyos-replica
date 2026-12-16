const csv = require('tinycsv'), zlib = require('node:zlib'), crypto = require('node:crypto');
const { execFileSync } = require('node:child_process');
const rows = csv.parse('a,1\nb,2\nc,3\n');
const total = rows.reduce((s, r) => s + Number(r[1]), 0);
const gz = zlib.gzipSync(Buffer.from(JSON.stringify(rows)));
const h = crypto.createHash('sha256').update(gz.length.toString()).digest('hex').slice(0, 12);
const ext = execFileSync('sha256sum', { input: 'cachy' }).toString().slice(0, 12);
console.log(JSON.stringify({ total, gz: gz.length, h, ext }));
