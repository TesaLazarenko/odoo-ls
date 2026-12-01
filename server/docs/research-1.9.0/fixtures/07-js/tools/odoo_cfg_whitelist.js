// odoo_cfg_whitelist.js <eslint dir> <odoo src> : Odoo's configuration with Odoo's own _eslintignore (the files Odoo's
// standard covers), counts by rule
const [dir, src] = process.argv.slice(2);
const path = require('path'), cp = require('child_process'), fs = require('fs');
const from = (m) => require(require.resolve(m, { paths: [dir] }));
const { ESLint } = from('eslint');
const rc = JSON.parse(fs.readFileSync(path.join(src, 'addons/web/tooling/_eslintrc.json'), 'utf8'));
const files = cp.execSync(`find addons odoo/addons -name '*.js' -path '*/static/*' -not -path '*/static/lib/*'`, { cwd: src, maxBuffer: 1 << 26 }).toString().trim().split('\n');
(async () => {
    const eslint = new ESLint({ cwd: src, useEslintrc: false, ignore: true, ignorePath: path.join(src, 'addons/web/tooling/_eslintignore'), resolvePluginsRelativeTo: dir,
        overrideConfig: { extends: rc.extends, parserOptions: { ...rc.parserOptions, ecmaVersion: 'latest' }, env: rc.env, globals: rc.globals, rules: { ...rc.rules, 'prettier/prettier': 'off' } } });
    const counts = {}; let linted = 0;
    const kept = [];
    for (const f of files) if (!(await eslint.isPathIgnored(f))) kept.push(f);
    for (let i = 0; i < kept.length; i += 300) for (const r of await eslint.lintFiles(kept.slice(i, i + 300))) { linted++; for (const m of r.messages) counts[m.ruleId] = (counts[m.ruleId] || 0) + 1; }
    console.log(src.split('/').pop(), 'files', files.length, 'covered by _eslintignore', linted, JSON.stringify(Object.entries(counts).sort((a, b) => b[1] - a[1])));
})();
