// server_in_whitelist.js <eslint dir> <odoo src> <items.json>: the server's lint diagnostics in the files Odoo's
// _eslintignore keeps (the files Odoo's standard covers), by rule
const [dir, src, itemsPath] = process.argv.slice(2);
const path = require('path'), fs = require('fs');
const from = (m) => require(require.resolve(m, { paths: [dir] }));
const { ESLint } = from('eslint');
(async () => {
    const eslint = new ESLint({ cwd: src, useEslintrc: false, ignore: true, ignorePath: path.join(src, 'addons/web/tooling/_eslintignore') });
    const items = JSON.parse(fs.readFileSync(itemsPath, 'utf8'));
    const cache = new Map(); const counts = {}; let n = 0;
    for (const it of items) {
        if (!cache.has(it.path)) cache.set(it.path, !(await eslint.isPathIgnored(it.path)));
        if (cache.get(it.path)) { n++; counts[it.code] = (counts[it.code] || 0) + 1; }
    }
    console.log(src.split('/').pop(), 'server lint diagnostics', items.length, 'in files covered by Odoo standard', n, JSON.stringify(Object.entries(counts).sort((a, b) => b[1] - a[1]).slice(0, 8)));
})();
