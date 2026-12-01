// odoo_cfg_all.js <eslint dir> <odoo src> <out.json>: Odoo's own _eslintrc.json (prettier off) on every JS file of
// <odoo src> outside static/lib, counts by rule.
const [dir, src, out] = process.argv.slice(2);
const fs = require('fs'), path = require('path'), cp = require('child_process');
const from = (m) => require(require.resolve(m, { paths: [dir] }));
const { ESLint } = from('eslint');
const rc = JSON.parse(fs.readFileSync(path.join(src, 'addons/web/tooling/_eslintrc.json'), 'utf8'));
const files = cp.execSync(`find addons odoo/addons -name '*.js' -path '*/static/*' -not -path '*/static/lib/*'`, { cwd: src, maxBuffer: 1 << 26 })
    .toString().trim().split('\n').map((f) => path.join(src, f));
(async () => {
    const eslint = new ESLint({ cwd: dir, useEslintrc: false, ignore: false, resolvePluginsRelativeTo: dir, allowInlineConfig: true,
        overrideConfig: { extends: rc.extends, parserOptions: { ...rc.parserOptions, ecmaVersion: 'latest' },
            env: rc.env, globals: rc.globals, rules: { ...rc.rules, 'prettier/prettier': 'off' } } });
    const counts = {}, fatal = [];
    for (let i = 0; i < files.length; i += 300) {
        for (const r of await eslint.lintFiles(files.slice(i, i + 300))) {
            for (const m of r.messages) {
                if (m.fatal) { fatal.push(r.filePath + ': ' + m.message); continue; }
                counts[m.ruleId] = (counts[m.ruleId] || 0) + 1;
            }
        }
    }
    fs.writeFileSync(out, JSON.stringify({ files: files.length, counts, fatal }, null, 1));
    console.log(files.length, JSON.stringify(Object.entries(counts).sort((a, b) => b[1] - a[1])), 'fatal', fatal.length);
})();
