// node_unused_j.js <mocha.js>: the function toByteArray of mocha.js (the copy of base64-js it bundles, lines 8069-8128 of
// Odoo 18's web_editor/static/src/js/editor/odoo-editor/test/lib/mocha.js) run as it is and with its variable j removed
// (`var i, j, ...`, `j = 0`, `j += 3`), on random inputs: the same bytes, so j changes nothing it does.
'use strict';
const fs = require('fs');
const vm = require('vm');
const src = fs.readFileSync(process.argv[2], 'utf8').split('\n');
const start = src.findIndex((l, i) => i > 8000 && /^\s*var lookup = \[\];/.test(l));
let end = src.findIndex((l, i) => i > start && /^\s*function toByteArray\(b64\)/.test(l));
let depth = 0, opened = false;
for (let n = end; n < src.length; n++) {
    depth += (src[n].match(/\{/g) || []).length - (src[n].match(/\}/g) || []).length; opened = opened || src[n].includes('{');
    if (opened && depth === 0) { end = n; break; }
}
const original = src.slice(start, end + 1).join('\n');
const withoutJ = original.replace('var i, j, l,', 'var i, l,').replace('i = 0, j = 0;', 'i = 0;').replace('i += 4, j += 3)', 'i += 4)');
if (withoutJ === original || /\bj\b/.test(withoutJ.slice(withoutJ.indexOf('function toByteArray')))) throw new Error('j not removed');
const run = (code) => { const ctx = { Uint8Array }; vm.createContext(ctx); vm.runInContext(code + '\nthis.toByteArray = toByteArray;', ctx); return ctx.toByteArray; };
const a = run(original), b = run(withoutJ);
let same = 0, n = 0;
for (let k = 0; k < 2000; k++) {
    const bytes = Buffer.from(Array.from({ length: Math.floor(Math.random() * 64) }, () => Math.floor(Math.random() * 256)));
    const b64 = bytes.toString('base64');
    const x = Array.from(a(b64)), y = Array.from(b(b64));
    n++; if (JSON.stringify(x) === JSON.stringify(y) && JSON.stringify(x) === JSON.stringify([...bytes])) same++;
}
console.log(`toByteArray of mocha.js (lines ${start + 1}-${end + 1}) with and without j, ${n} random inputs: the same bytes (and the decoded input) ${same} times`);
