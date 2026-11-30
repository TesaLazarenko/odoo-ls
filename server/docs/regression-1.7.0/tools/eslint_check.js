// eslint_check.js <eslint dir> <items.json> <odoo eslintrc> <out>: the lint diagnostics of oxc (the bot project, Odoo's
// own JS) checked by ESLint 8, the linter of Odoo's tooling (`addons/web/tooling/_package.json`), installed in
// <eslint dir> with eslint-plugin-unicorn 49 (npm install there):
// - the same rule alone, ESLint's defaults: does ESLint report it on the same line (the same name for no-unused-vars)?
// - Odoo's own configuration (`_eslintrc.json`, its formatting rule `prettier/prettier` off): does Odoo's standard report it?
// - no-unused-vars with the options oxc applies (`args: all`, `caughtErrors: all`; ESLint 8 defaults to `after-used` and
//   `none`): does ESLint report the same name inside the same function (ESLint reports a variable assigned again at its
//   last assignment, "assigned a value but never used", oxc at its declaration)?
// items.json: [{path, range: {start: {line, character}}, code, message}] (LSP positions).
'use strict';
const path = require('path');
const fs = require('fs');
const [dir, itemsPath, odooRc, outPath] = process.argv.slice(2);
const from = (m) => require(require.resolve(m, { paths: [dir] }));
const { ESLint } = from('eslint');
const items = JSON.parse(fs.readFileSync(itemsPath, 'utf8')).map((item) => ({ ...item, path: require('path').isAbsolute(item.path) ? item.path
    : require('path').join(process.env.ODOO_SRC_ROOT || require('path').join(require('os').homedir(), 'odoo_linter', '.odoo-src'), item.path) }));

const ruleOf = (code) => {
    const m = String(code).match(/^oxc_(\w+)\((.*)\)$/);
    return m[1] === 'eslint' ? m[2] : `${m[1]}/${m[2]}`;
};
const parserOptions = { ecmaVersion: 'latest', sourceType: 'module' };
const env = { browser: true, es2022: true, node: true };

async function lint(files, rules, base) {
    const eslint = new ESLint({
        cwd: dir, useEslintrc: false, ignore: false, resolvePluginsRelativeTo: dir, allowInlineConfig: false,
        overrideConfig: { ...base, parserOptions, env, plugins: ['unicorn', ...((base && base.plugins) || [])], rules },
    });
    const out = new Map();
    for (const result of await eslint.lintFiles(files)) {
        for (const m of result.messages) {
            // the same rule on the same line (ESLint reports the start of the node, oxc that of its label); for
            // no-unused-vars also the same name
            const name = (m.message.match(/'([^']*)'/) || [])[1] || '';
            const key = `${result.filePath}:${m.line}:${m.ruleId}:${m.ruleId === 'no-unused-vars' ? name : ''}`;
            out.set(key, m.message);
            if (m.fatal) out.set(`${result.filePath}:fatal`, m.message);
        }
    }
    return out;
}

(async () => {
    const byRule = new Map();
    for (const item of items) {
        const rule = ruleOf(item.code);
        if (!byRule.has(rule)) byRule.set(rule, new Set());
        byRule.get(rule).add(item.path);
    }
    const known = new Set([...from('eslint/use-at-your-own-risk').builtinRules.keys()]
        .concat(Object.keys(from('eslint-plugin-unicorn').rules).map((r) => `unicorn/${r}`)));
    // the rule alone, defaults
    const alone = new Map();
    for (const [rule, files] of byRule) {
        if (!known.has(rule)) continue;
        for (const [k, v] of await lint([...files], { [rule]: 'error' })) alone.set(k, v);
    }
    // no-unused-vars with the options of oxc: the reports by file and name, matched in the function declaring the name
    const withOptions = new Map();
    if (byRule.has('no-unused-vars')) {
        const eslint = new ESLint({ cwd: dir, useEslintrc: false, ignore: false, allowInlineConfig: false,
            overrideConfig: { parserOptions, env, rules: { 'no-unused-vars': ['error', { vars: 'all', args: 'all', caughtErrors: 'all', ignoreRestSiblings: false }] } } });
        for (const result of await eslint.lintFiles([...byRule.get('no-unused-vars')])) {
            for (const m of result.messages) {
                const name = (m.message.match(/'([^']*)'/) || [])[1] || '';
                const key = `${result.filePath}:${name}`;
                if (!withOptions.has(key)) withOptions.set(key, []);
                withOptions.get(key).push(m);
            }
        }
    }
    // the function (or program) declaring the identifier at a position: its line range
    const espree = from('espree');
    const asts = new Map();
    const scopeLines = (file, line, column) => {
        if (!asts.has(file)) {
            let ast = null;
            for (const sourceType of ['module', 'script']) {
                try { ast = espree.parse(fs.readFileSync(file, 'utf8'), { ecmaVersion: 'latest', sourceType, loc: true }); break; } catch (e) { /* next */ }
            }
            asts.set(file, ast);
        }
        const ast = asts.get(file);
        if (!ast) return null;
        let best = [ast.loc.start.line, ast.loc.end.line];
        const visit = (n) => {
            if (!n || typeof n.type !== 'string') return;
            const inside = (n.loc.start.line < line || (n.loc.start.line === line && n.loc.start.column <= column)) && (line < n.loc.end.line || (line === n.loc.end.line && column <= n.loc.end.column));
            if (!inside) return;
            if (/Function/.test(n.type) || n.type === 'CatchClause') best = [n.loc.start.line, n.loc.end.line];
            for (const k of Object.keys(n)) { if (k === 'loc' || k === 'parent') continue; const v = n[k]; if (Array.isArray(v)) v.forEach(visit); else if (v && typeof v.type === 'string') visit(v); }
        };
        visit(ast);
        return best;
    };
    // Odoo's configuration
    const rc = JSON.parse(fs.readFileSync(odooRc, 'utf8'));
    const odoo = await lint([...new Set(items.map((i) => i.path))], { ...rc.rules, 'prettier/prettier': 'off' },
        { extends: (rc.extends || []).filter((e) => !e.includes('prettier')), globals: rc.globals });
    const lines = [], counts = {};
    for (const item of items) {
        const rule = ruleOf(item.code);
        const key = `${item.path}:${item.range.start.line + 1}:${rule}:${rule === 'no-unused-vars' ? (item.message.match(/'([^']*)'/) || [])[1] : ''}`;
        const fatal = alone.get(`${item.path}:fatal`) || odoo.get(`${item.path}:fatal`);
        const a = known.has(rule) ? (alone.has(key) ? 'yes' : 'no') : 'rule not in ESLint 8';
        const o = odoo.has(key) ? 'yes' : 'no';
        let w = '';
        if (rule === 'no-unused-vars') {
            const name = (item.message.match(/'([^']*)'/) || [])[1];
            const range = scopeLines(item.path, item.range.start.line + 1, item.range.start.character);
            const hit = (withOptions.get(`${item.path}:${name}`) || []).find((m) => range && range[0] <= m.line && m.line <= range[1]);
            w = ` | with the options of oxc (args: all, caughtErrors: all): ${hit ? `yes (line ${hit.line}: ${hit.message})` : 'no'}`;
        }
        const c = (counts[rule] = counts[rule] || { yes: 0, no: 0, absent: 0, odoo: 0 });
        c[a === 'yes' ? 'yes' : a === 'no' ? 'no' : 'absent']++;
        if (o === 'yes') c.odoo++;
        lines.push(`${a === 'yes' ? 'OK' : a === 'no' ? 'NO' : '--'} ${item.path.split('.odoo-src/').pop()}:${item.range.start.line + 1}:${item.range.start.character + 1} ${rule} | ESLint, the rule alone: ${a}${w} | Odoo's configuration: ${o}${fatal ? ' | parse error: ' + fatal : ''}`);
    }
    const summary = Object.entries(counts).sort((x, y) => (y[1].yes + y[1].no + y[1].absent) - (x[1].yes + x[1].no + x[1].absent))
        .map(([r, c]) => `# ${r}: ESLint reports ${c.yes}, not ${c.no}${c.absent ? `, rule not in ESLint 8: ${c.absent}` : ''}; Odoo's configuration reports ${c.odoo}`);
    const total = Object.values(counts).reduce((t, c) => ({ yes: t.yes + c.yes, no: t.no + c.no, absent: t.absent + c.absent, odoo: t.odoo + c.odoo }), { yes: 0, no: 0, absent: 0, odoo: 0 });
    const head = `# ${items.length} lint diagnostics of oxc, ESLint ${ESLint.version}: the rule alone reports ${total.yes}, not ${total.no}, rule absent ${total.absent}; Odoo's configuration reports ${total.odoo}`;
    fs.writeFileSync(outPath, [head, ...summary, ...lines].join('\n') + '\n');
    console.log(head); console.log(summary.join('\n'));
})().catch((e) => { console.error(e); process.exit(1); });
