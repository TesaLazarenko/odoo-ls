// tsc_unused_check.js <typescript dir> <items.json> <out>: the no-unused-vars diagnostics of oxc checked by the TypeScript
// compiler (installed with npm in <typescript dir>) on the JavaScript files themselves (`allowJs`, `checkJs`,
// `noUnusedLocals`, `noUnusedParameters`): does it report the same name as declared but never read (TS6133, TS6196,
// TS6198) in the same function? TypeScript is a third implementation, apart from oxc and ESLint. Catch parameters are not
// checked by TypeScript ("rule absent").
// items.json as js_rules_check.js (paths relative to ODOO_SRC_ROOT or absolute).
'use strict';
const fs = require('fs');
const path = require('path');
const os = require('os');
const [dir, itemsPath, outPath] = process.argv.slice(2);
const ts = require(require.resolve('typescript', { paths: [dir] }));
const root = process.env.ODOO_SRC_ROOT || path.join(os.homedir(), 'odoo_linter', '.odoo-src');
const items = JSON.parse(fs.readFileSync(itemsPath, 'utf8'))
    .filter((i) => String(i.code).includes('no-unused-vars'))
    .map((i) => ({ ...i, path: path.isAbsolute(i.path) ? i.path : path.join(root, i.path) }));
const UNUSED = new Set([6133, 6196, 6198]);
const byFile = new Map();
for (const item of items) { if (!byFile.has(item.path)) byFile.set(item.path, []); byFile.get(item.path).push(item); }
const lines = [], counts = { yes: 0, no: 0, absent: 0, underscore: 0 };
for (const [file, fileItems] of byFile) {
    const program = ts.createProgram([file], { allowJs: true, checkJs: true, noEmit: true, noUnusedLocals: true, noUnusedParameters: true,
        target: ts.ScriptTarget.ESNext, module: ts.ModuleKind.ESNext, noResolve: true, types: [], skipLibCheck: true });
    const source = program.getSourceFile(file);
    const diagnostics = [...program.getSemanticDiagnostics(source), ...program.getSuggestionDiagnostics ? [] : []]
        .filter((d) => UNUSED.has(d.code) && d.file && d.file.fileName === source.fileName);
    // the function (or catch, or file) around a position: its range
    const around = (pos) => {
        let best = [0, source.end];
        const visit = (node) => {
            if (node.pos > pos || node.end < pos) return;
            if (ts.isFunctionLike(node) || ts.isCatchClause(node)) best = [node.pos, node.end];
            ts.forEachChild(node, visit);
        };
        visit(source);
        return best;
    };
    for (const item of fileItems) {
        const name = (item.message.match(/'([^']*)'/) || [])[1];
        const pos = source.getPositionOfLineAndCharacter(item.range.start.line, item.range.start.character);
        const [start, end] = around(pos);
        // the name itself, or the destructuring pattern holding it when none of its names is used (TS6198, without names)
        const hit = diagnostics.find((d) => d.start >= start && d.start <= end && (ts.flattenDiagnosticMessageText(d.messageText, ' ').includes(`'${name}'`)
            || (d.code === 6198 && d.start <= pos && pos <= d.start + d.length)));
        const isCatch = /^Catch parameter/.test(item.message);
        // TypeScript leaves out the names starting with `_` (its convention for unused on purpose)
        const underscore = name && name.startsWith('_');
        const verdict = hit ? 'yes' : isCatch ? 'absent' : underscore ? 'underscore' : 'no';
        counts[verdict]++;
        const where = hit ? ` (line ${source.getLineAndCharacterOfPosition(hit.start).line + 1}: TS${hit.code} ${ts.flattenDiagnosticMessageText(hit.messageText, ' ')})` : '';
        lines.push(`${verdict === 'yes' ? 'OK' : verdict === 'no' ? 'NO' : '--'} ${item.path.split('.odoo-src/').pop()}:${item.range.start.line + 1}:${item.range.start.character + 1} no-unused-vars | TypeScript ${ts.version}: ${verdict === 'absent' ? 'catch parameters not checked' : verdict === 'underscore' ? 'a name starting with _ not checked' : verdict}${where}`);
    }
}
const head = `# ${items.length} no-unused-vars diagnostics of oxc, TypeScript ${ts.version} (checkJs, noUnusedLocals, noUnusedParameters): reported ${counts.yes}, not ${counts.no}, not checked by TypeScript: catch parameters ${counts.absent}, names starting with _ ${counts.underscore}`;
fs.writeFileSync(outPath, [head, ...lines].join('\n') + '\n');
console.log(head);
