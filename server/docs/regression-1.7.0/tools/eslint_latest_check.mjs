// eslint_latest_check.mjs <eslint dir> <items.json> <out>: the lint diagnostics of oxc checked again by the current ESLint
// and eslint-plugin-unicorn (flat configuration, installed with npm in <eslint dir>): the same rule alone, with the
// options oxc applies (no-unused-vars: `args: all`, `caughtErrors: all`), on the same line, or for no-unused-vars on the
// same name inside the same function (ESLint reports a variable assigned again at its last assignment).
// items.json as js_rules_check.js (paths relative to ODOO_SRC_ROOT or absolute).
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { createRequire } from 'node:module';

const [dir, itemsPath, outPath] = process.argv.slice(2);
const require = createRequire(path.join(path.resolve(dir), 'package.json'));
const { ESLint } = require('eslint');
const unicorn = (await import(require.resolve('eslint-plugin-unicorn'))).default;
const globals = require('globals');
const espree = require('espree');
const root = process.env.ODOO_SRC_ROOT || path.join(os.homedir(), 'odoo_linter', '.odoo-src');
const items = JSON.parse(fs.readFileSync(itemsPath, 'utf8')).map((i) => ({ ...i, path: path.isAbsolute(i.path) ? i.path : path.join(root, i.path) }));
const ruleOf = (code) => { const m = String(code).match(/^oxc_(\w+)\((.*)\)$/); return m[1] === 'eslint' ? m[2] : `${m[1]}/${m[2]}`; };
const OPTIONS = { 'no-unused-vars': ['error', { vars: 'all', args: 'all', caughtErrors: 'all', ignoreRestSiblings: false }] };
const known = new Set([...require('eslint/use-at-your-own-risk').builtinRules.keys(), ...Object.keys(unicorn.rules).map((r) => `unicorn/${r}`)]);

const byRule = new Map();
for (const item of items) { const r = ruleOf(item.code); if (!byRule.has(r)) byRule.set(r, new Set()); byRule.get(r).add(item.path); }
const reports = new Map();   // rule -> file -> messages
for (const [rule, files] of byRule) {
    if (!known.has(rule)) continue;
    const eslint = new ESLint({ cwd: root, overrideConfigFile: true, ignore: false, allowInlineConfig: false,
        overrideConfig: [{ files: ['**/*.js'], languageOptions: { ecmaVersion: 'latest', sourceType: 'module', globals: { ...globals.browser, ...globals.node } },
            plugins: { unicorn }, rules: { [rule]: OPTIONS[rule] || 'error' } }] });
    const byFile = new Map();
    for (const result of await eslint.lintFiles([...files])) byFile.set(result.filePath, result.messages);
    reports.set(rule, byFile);
}
const asts = new Map();
function functionLines(file, line, column) {
    if (!asts.has(file)) {
        let ast = null;
        for (const sourceType of ['module', 'script']) {
            try { ast = espree.parse(fs.readFileSync(file, 'utf8'), { ecmaVersion: 'latest', sourceType, loc: true }); break; } catch { /* next */ }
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
}
const lines = [], counts = {};
for (const item of items) {
    const rule = ruleOf(item.code);
    const line = item.range.start.line + 1;
    let verdict, detail = '';
    if (!known.has(rule)) verdict = 'absent';
    else {
        const messages = (reports.get(rule).get(item.path) || []).filter((m) => m.ruleId === rule);
        const fatal = (reports.get(rule).get(item.path) || []).find((m) => m.fatal);
        let hit;
        if (rule === 'no-unused-vars') {
            const name = (item.message.match(/'([^']*)'/) || [])[1];
            const range = functionLines(item.path, line, item.range.start.character);
            hit = messages.find((m) => (m.message.match(/'([^']*)'/) || [])[1] === name && range && range[0] <= m.line && m.line <= range[1]);
        } else hit = messages.find((m) => m.line === line);
        verdict = hit ? 'yes' : 'no';
        detail = hit ? `line ${hit.line}: ${hit.message}` : fatal ? `parse error: ${fatal.message}` : '';
    }
    (counts[rule] = counts[rule] || { yes: 0, no: 0, absent: 0 })[verdict]++;
    lines.push(`${verdict === 'yes' ? 'OK' : verdict === 'no' ? 'NO' : '--'} ${item.path.split('.odoo-src/').pop()}:${line}:${item.range.start.character + 1} ${rule} | ESLint ${ESLint.version}, unicorn ${unicorn.meta.version}: ${verdict}${detail ? ' (' + detail + ')' : ''}`);
}
const total = Object.values(counts).reduce((t, c) => ({ yes: t.yes + c.yes, no: t.no + c.no, absent: t.absent + c.absent }), { yes: 0, no: 0, absent: 0 });
const head = `# ${items.length} lint diagnostics of oxc, ESLint ${ESLint.version} with eslint-plugin-unicorn ${unicorn.meta.version}, each rule alone with the options of oxc: reported ${total.yes}, not ${total.no}, rule absent ${total.absent}`;
const summary = Object.entries(counts).map(([r, c]) => `# ${r}: ${c.yes} reported, ${c.no} not${c.absent ? `, absent ${c.absent}` : ''}`);
fs.writeFileSync(outPath, [head, ...summary, ...lines].join('\n') + '\n');
console.log(head);
console.log(summary.filter((l) => !/: \d+ reported, 0 not$/.test(l)).join('\n'));
