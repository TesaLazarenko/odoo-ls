// odoo_cfg_files.js <eslint dir> <odoo _eslintrc.json> <files...>: Odoo's configuration (prettier/prettier off) on files
const [dir, rcPath, ...files] = process.argv.slice(2);
const from = (m) => require(require.resolve(m, { paths: [dir] }));
const { ESLint } = from('eslint');
const rc = JSON.parse(require('fs').readFileSync(rcPath, 'utf8'));
(async () => {
    const eslint = new ESLint({ cwd: dir, useEslintrc: false, ignore: false, resolvePluginsRelativeTo: dir,
        overrideConfig: { extends: rc.extends, parserOptions: { ...rc.parserOptions, ecmaVersion: 'latest' }, env: rc.env, globals: rc.globals,
            rules: { ...rc.rules, 'prettier/prettier': 'off' } } });
    for (const r of await eslint.lintFiles(files)) for (const m of r.messages) console.log(r.filePath.split('/').pop(), m.line, m.ruleId, m.message);
})();
