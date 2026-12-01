// bot_counts.js <eslint dir> <odoo _eslintrc.json> <files...>: Odoo's configuration vs no-unused-vars with oxc's defaults
const [dir, rcPath, ...files] = process.argv.slice(2);
const from = (m) => require(require.resolve(m, { paths: [dir] }));
const { ESLint } = from('eslint');
const rc = JSON.parse(require('fs').readFileSync(rcPath, 'utf8'));
const count = async (cfg) => { const c = {}; for (const r of await new ESLint({ cwd: dir, useEslintrc: false, ignore: false, resolvePluginsRelativeTo: dir, overrideConfig: cfg }).lintFiles(files)) for (const m of r.messages) c[m.ruleId] = (c[m.ruleId] || 0) + 1; return c; };
(async () => {
    const po = { ...rc.parserOptions, ecmaVersion: 'latest' };
    console.log('odoo', JSON.stringify(await count({ extends: rc.extends, parserOptions: po, env: rc.env, globals: rc.globals, rules: { ...rc.rules, 'prettier/prettier': 'off' } })));
    console.log('oxc-like', JSON.stringify(await count({ parserOptions: po, rules: { 'no-unused-vars': ['error', { args: 'after-used', caughtErrors: 'all' }], 'no-unused-expressions': 'error' } })));
})();
