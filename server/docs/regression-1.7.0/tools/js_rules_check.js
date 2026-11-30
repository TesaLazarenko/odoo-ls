// js_rules_check.js <items.json> <out>: each lint diagnostic of oxc (the bot project, Odoo's own JS) checked again on
// the source with another parser, acorn (the one bundled with Node, nothing of oxc): what the rule states is true of the
// code at that place. One line each: OK (the statement holds), NO (it does not), with what was found.
// Run: node --expose-internals js_rules_check.js items.json out.txt
// items.json: [{path, range: {start: {line, character}}, code, message}] (LSP positions, UTF-16 like JS strings); a path
// relative to ODOO_SRC_ROOT (default ~/odoo_linter/.odoo-src) or absolute.
'use strict';
const fs = require('fs');
const acorn = require('internal/deps/acorn/acorn/dist/acorn');

const items = JSON.parse(fs.readFileSync(process.argv[2], 'utf8')).map((item) => ({ ...item, path: require('path').isAbsolute(item.path) ? item.path
    : require('path').join(process.env.ODOO_SRC_ROOT || require('path').join(require('os').homedir(), 'odoo_linter', '.odoo-src'), item.path) }));
const parsed = new Map();
function parse(path, text) {
    const cacheKey = text === undefined ? path : `${path}#${text.length}#${text.slice(0, 64)}#${hash(text)}`;
    if (parsed.has(cacheKey)) return parsed.get(cacheKey);
    const src = text === undefined ? fs.readFileSync(path, 'utf8') : text;
    const opts = { ecmaVersion: 'latest', locations: false, allowHashBang: true, allowReturnOutsideFunction: true,
        allowAwaitOutsideFunction: true, allowImportExportEverywhere: true, preserveParens: true };
    let ast = null, error = null;
    for (const sourceType of ['module', 'script']) {
        try { ast = acorn.parse(src, { ...opts, sourceType }); break; } catch (e) { error = e; }
    }
    const lineStarts = [0];
    for (let i = 0; i < src.length; i++) if (src[i] === '\n') lineStarts.push(i + 1);
    const result = { src, ast, error, lineStarts };
    parsed.set(cacheKey, result);
    return result;
}
function hash(text) { let h = 0; for (let i = 0; i < text.length; i++) h = (h * 31 + text.charCodeAt(i)) | 0; return h; }

// every node with its parent and the key it is under
function* nodes(node, parent = null, key = null, ancestors = []) {
    if (!node || typeof node.type !== 'string') return;
    yield { node, parent, key, ancestors };
    const next = [...ancestors, node];
    for (const k of Object.keys(node)) {
        if (k === 'type' || k === 'start' || k === 'end') continue;
        const v = node[k];
        if (Array.isArray(v)) { for (const c of v) if (c && typeof c.type === 'string') yield* nodes(c, node, k, next); }
        else if (v && typeof v.type === 'string') yield* nodes(v, node, k, next);
    }
}
const unparen = (n) => { while (n && n.type === 'ParenthesizedExpression') n = n.expression; return n; };
const FUNCTIONS = new Set(['FunctionDeclaration', 'FunctionExpression', 'ArrowFunctionExpression']);

// the identifiers a pattern binds
function bound(pattern, out = []) {
    if (!pattern) return out;
    switch (pattern.type) {
        case 'Identifier': out.push(pattern); break;
        case 'ObjectPattern': for (const p of pattern.properties) bound(p.type === 'RestElement' ? p.argument : p.value, out); break;
        case 'ArrayPattern': for (const e of pattern.elements) bound(e, out); break;
        case 'RestElement': bound(pattern.argument, out); break;
        case 'AssignmentPattern': bound(pattern.left, out); break;
    }
    return out;
}
// whether a scope node (function, block, catch, for, class, program) declares `name` itself
function declares(scope, name) {
    const has = (pattern) => bound(pattern).some((i) => i.name === name);
    if (FUNCTIONS.has(scope.type)) {
        if (scope.params.some(has)) return true;
        if (scope.type === 'FunctionExpression' && scope.id && scope.id.name === name) return true;
        // var and function declarations of the body, hoisted (not those of nested functions)
        const stack = scope.body.type === 'BlockStatement' ? [...scope.body.body] : [];
        while (stack.length) {
            const s = stack.pop();
            if (!s || typeof s.type !== 'string' || FUNCTIONS.has(s.type) && s.type !== 'FunctionDeclaration') continue;
            if (s.type === 'FunctionDeclaration') { if (s.id && s.id.name === name) return true; continue; }
            if (s.type === 'VariableDeclaration' && s.kind === 'var' && s.declarations.some((d) => has(d.id))) return true;
            if (s.type === 'ClassDeclaration' || s.type === 'ClassExpression') continue;
            for (const k of Object.keys(s)) {
                const v = s[k];
                if (Array.isArray(v)) stack.push(...v.filter((c) => c && typeof c.type === 'string'));
                else if (v && typeof v.type === 'string' && k !== 'type') stack.push(v);
            }
        }
        return false;
    }
    if (scope.type === 'CatchClause') return has(scope.param);
    const body = scope.type === 'BlockStatement' || scope.type === 'Program' || scope.type === 'StaticBlock' ? scope.body
        : scope.type === 'SwitchStatement' ? scope.cases.flatMap((c) => c.consequent) : [];
    for (const s of body) {
        if (s.type === 'VariableDeclaration' && s.kind !== 'var' && s.declarations.some((d) => has(d.id))) return true;
        if ((s.type === 'ClassDeclaration' || s.type === 'FunctionDeclaration') && s.id && s.id.name === name) return true;
        if (s.type === 'ImportDeclaration' && s.specifiers.some((sp) => sp.local.name === name)) return true;
    }
    if ((scope.type === 'ForStatement' || scope.type === 'ForInStatement' || scope.type === 'ForOfStatement')) {
        const init = scope.init || scope.left;
        if (init && init.type === 'VariableDeclaration' && init.kind !== 'var' && init.declarations.some((d) => has(d.id))) return true;
    }
    if (scope.type === 'ClassExpression' && scope.id && scope.id.name === name) return true;
    return false;
}
// whether an identifier is a reference to a variable, and how: 'read', 'write' (target of `=`), or null (a name that
// is not a reference: property key, member name, binding, label)
function referenceKind(id, parent, key, ancestors) {
    if (!parent) return 'read';
    switch (parent.type) {
        case 'MemberExpression': return key === 'property' && !parent.computed ? null : 'read';
        case 'Property': if (key === 'key' && !parent.computed && !parent.shorthand) return null; break;
        case 'PropertyDefinition': case 'MethodDefinition': if (key === 'key' && !parent.computed) return null; break;
        case 'LabeledStatement': case 'BreakStatement': case 'ContinueStatement': return null;
        case 'ImportSpecifier': case 'ImportDefaultSpecifier': case 'ImportNamespaceSpecifier': return null;
        case 'ExportSpecifier': return key === 'local' ? 'read' : null;
        case 'MetaProperty': return null;
        case 'FunctionDeclaration': case 'FunctionExpression': case 'ClassDeclaration': case 'ClassExpression':
            if (key === 'id') return null; break;
    }
    // inside a binding pattern (declaration, parameter, catch) or an assignment target
    const chain = [...ancestors, parent];
    let child = id;
    for (let i = chain.length - 1; i >= 0; i--) {
        const a = chain[i];
        const k = i === chain.length - 1 ? key : Object.keys(a).find((kk) => a[kk] === child || (Array.isArray(a[kk]) && a[kk].includes(child)));
        if (a.type === 'AssignmentPattern' && k === 'right') return 'read';
        if (a.type === 'Property' && k === 'key' && a.computed) return 'read';
        if (a.type === 'VariableDeclarator') return k === 'id' ? null : 'read';
        if (FUNCTIONS.has(a.type)) return k === 'params' ? null : 'read';
        if (a.type === 'CatchClause') return k === 'param' ? null : 'read';
        if (a.type === 'AssignmentExpression') {
            if (k === 'left') return a.operator === '=' ? 'write' : 'self';
            // `x = f(x)`: a read of x only to assign x again, the value of the assignment unused
            const left = unparen(a.left);
            if (left.type === 'Identifier' && left.name === id.name) {
                const holder = chain[i - 1];
                if (!holder || holder.type === 'ExpressionStatement' || holder.type === 'SequenceExpression' || (holder.type === 'ForStatement' && holder.update === a)) return 'self';
            }
            return 'read';
        }
        if (a.type === 'UpdateExpression') {
            const holder = chain[i - 1];
            return !holder || holder.type === 'ExpressionStatement' || holder.type === 'SequenceExpression' || holder.type === 'ForStatement' ? 'self' : 'read';
        }
        if ((a.type === 'ForInStatement' || a.type === 'ForOfStatement') && k === 'left') return 'write';
        if (!['ObjectPattern', 'ArrayPattern', 'RestElement', 'AssignmentPattern', 'Property'].includes(a.type)) return 'read';
        child = a;
    }
    return 'read';
}
// the references to `name` inside `root` that resolve to the binding of `root` (not shadowed by an inner scope)
function references(root, name) {
    const found = [];
    const visit = (node, parent, key, ancestors) => {
        if (!node || typeof node.type !== 'string') return;
        if (node !== root && parent && (FUNCTIONS.has(node.type) || ['BlockStatement', 'CatchClause', 'ForStatement', 'ForInStatement', 'ForOfStatement', 'SwitchStatement', 'ClassExpression', 'StaticBlock'].includes(node.type)) && declares(node, name)) return;
        if (node.type === 'Identifier' && node.name === name) {
            let kind = referenceKind(node, parent, key, ancestors);
            if (kind === 'read') {
                const chain = [...ancestors, parent];
                for (let i = chain.length - 1; i >= 0; i--) {
                    const a = chain[i];
                    if (FUNCTIONS.has(a.type)) break;
                    if (a.type === 'AssignmentExpression' && unparen(a.left).type === 'Identifier' && unparen(a.left).name === name && a.right.start <= node.start && node.end <= a.right.end) {
                        const holder = chain[i - 1];
                        if (!holder || holder.type === 'ExpressionStatement' || holder.type === 'SequenceExpression' || (holder.type === 'ForStatement' && holder.update === a)) kind = 'self';
                        break;
                    }
                }
            }
            if (kind) found.push({ node, kind });
        }
        const next = [...ancestors, ...(parent ? [parent] : [])];
        for (const k of Object.keys(node)) {
            if (k === 'type') continue;
            const v = node[k];
            if (Array.isArray(v)) { for (const c of v) visit(c, node, k, parent ? next : ancestors); }
            else if (v && typeof v.type === 'string') visit(v, node, k, parent ? next : ancestors);
        }
    };
    visit(root, null, null, []);
    return found;
}

const VALID_EXPRESSION = /^(?:Assignment|Call|New|Update|Yield|Await|Import)Expression$/;
function usedExpression(e) {
    e = unparen(e);
    if (VALID_EXPRESSION.test(e.type)) return true;
    if (e.type === 'UnaryExpression' && (e.operator === 'delete' || e.operator === 'void')) return true;
    if (e.type === 'ChainExpression') return unparen(e.expression).type === 'CallExpression';
    // ESLint 8 (Odoo's tooling) checks a sequence as a whole: `(a = 1), (b = 2)` is not used
    return false;
}
const STRING_ESCAPES = new Set([...'\\nrvtbfux0123456789\n\r\u2028\u2029']);
const REGEX_ESCAPES = new Set([...'\\^$.*+?()[]{}|/-dDwWsSbBnrtvfcxukpP0123456789']);
const NEW_ARRAY_METHODS = new Set(['map', 'filter', 'slice', 'concat', 'flat', 'flatMap', 'split', 'toSorted', 'toReversed', 'toSpliced', 'with', 'from', 'of', 'keys', 'values', 'entries', 'getOwnPropertyNames', 'matchAll']);

function check(item, text) {
    const f = parse(item.path, text);
    if (!f.ast) return [false, `acorn cannot parse the file: ${f.error && f.error.message}`];
    const offset = f.lineStarts[item.range.start.line] + item.range.start.character;
    const rule = String(item.code).replace(/^oxc_\w+\((.*)\)$/, '$1');
    const all = [...nodes(f.ast)];
    const at = (type) => all.filter((x) => x.node.start === offset && (!type || type.includes(x.node.type)));
    const around = (type) => all.filter((x) => x.node.start <= offset && offset < x.node.end && type.includes(x.node.type)).pop();
    const name = (item.message.match(/'([^']*)'/) || [])[1];
    switch (rule) {
        case 'no-unused-vars': {
            const id = at(['Identifier']).find((x) => x.node.name === name);
            if (!id) return [false, `no identifier ${name} at the position`];
            // its scope: the function of a parameter, the catch clause, the block or function of a declaration
            const owner = [...id.ancestors, id.parent].reverse().find((a) => FUNCTIONS.has(a.type) || a.type === 'CatchClause' || a.type === 'VariableDeclaration');
            let scope = owner;
            if (owner && owner.type === 'VariableDeclaration') {
                const chain = [...id.ancestors, id.parent].reverse();
                scope = chain.find((a) => owner.kind === 'var' ? FUNCTIONS.has(a.type) || a.type === 'Program' : (a !== owner && ['BlockStatement', 'Program', 'ForStatement', 'ForInStatement', 'ForOfStatement', 'SwitchStatement', 'StaticBlock'].includes(a.type) || FUNCTIONS.has(a.type)));
            }
            if (!scope) return [false, 'no scope found'];
            const refs = references(scope, name).filter((r) => r.node !== id.node);
            const reads = refs.filter((r) => r.kind === 'read');
            const kind = owner.type === 'VariableDeclaration' ? 'variable' : owner.type === 'CatchClause' ? 'catch parameter' : 'parameter';
            const selves = refs.filter((r) => r.kind === 'self').length;
            return [reads.length === 0, `${kind} ${name}: ${reads.length} read(s), ${refs.length - reads.length - selves} write(s), ${selves} read(s) only to update itself, in its scope`];
        }
        case 'no-unused-expressions': {
            const st = at(['ExpressionStatement'])[0] || around(['ExpressionStatement']) && { node: around(['ExpressionStatement']) };
            if (!st) return [false, 'no expression statement at the position'];
            const e = unparen(st.node.expression);
            if (st.node.directive) return [false, 'a directive'];
            return [!usedExpression(e), `expression statement of a ${e.type}${e.operator ? ' ' + e.operator : ''}, no call, assignment, update, new, await or yield`];
        }
        case 'no-useless-escape': {
            const bs = f.src[offset] === '\\' ? offset : f.src[offset - 1] === '\\' ? offset - 1 : -1;
            if (bs < 0) return [false, 'no backslash at the position'];
            const c = f.src[bs + 1];
            const lit = around(['Literal', 'TemplateElement']);
            if (!lit) return [false, 'not inside a string, template or regex'];
            if (lit.type === 'TemplateElement') return [!STRING_ESCAPES.has(c) && !'`${'.includes(c), `\\${c} in a template literal`];
            if (lit.regex) return [!REGEX_ESCAPES.has(c), `\\${c} in the regex /${lit.regex.pattern}/`];
            const quote = f.src[lit.start];
            return [!STRING_ESCAPES.has(c) && c !== quote, `\\${c} in a string quoted with ${quote}`];
        }
        case 'no-new-array': {
            const n = at(['NewExpression'])[0];
            if (!n) return [false, 'no new expression at the position'];
            const ok = n.node.callee.type === 'Identifier' && n.node.callee.name === 'Array' && n.node.arguments.length === 1 && n.node.arguments[0].type !== 'SpreadElement';
            return [ok, `new ${n.node.callee.name}(${n.node.arguments.length} argument(s))`];
        }
        case 'no-useless-spread': {
            const sp = all.filter((x) => x.node.type === 'SpreadElement' && x.node.start <= offset && offset < x.node.end).pop()
                || all.filter((x) => x.node.type === 'ArrayExpression' && x.node.start === offset).map((x) => ({ node: x.node.elements[0], parent: x.node })).find((x) => x.node && x.node.type === 'SpreadElement');
            if (!sp) return [false, 'no spread at the position'];
            const arg = unparen(sp.node.argument);
            const inArray = sp.parent && sp.parent.type === 'ArrayExpression';
            let how = arg.type;
            // `[...[a, b]]`, `[...(c ? [] : [x])]`: the array spread is the array itself
            let ok = arg.type === 'ArrayExpression' || (arg.type === 'ConditionalExpression' && inArray && sp.parent.elements.length === 1 && [arg.consequent, arg.alternate].every((b) => unparen(b).type === 'ArrayExpression'));
            if (!ok && arg.type === 'CallExpression') {
                const callee = unparen(arg.callee);
                const method = callee.type === 'MemberExpression' && !callee.computed ? callee.property.name : null;
                how = `${method || callee.type}()`;
                ok = inArray && sp.parent.elements.length === 1 && NEW_ARRAY_METHODS.has(method);
            }
            const loop = all.find((x) => x.node.type === 'ForOfStatement' && unparen(x.node.right) === sp.parent);
            if (loop && inArray && sp.parent.elements.length === 1 && !/accepts an iterable/.test(item.message)) {
                const iterable = f.src.slice(arg.start, arg.end);
                const live = /\.(childNodes|children|classList|relList|attributes|options|selectedOptions|rows|cells|tBodies|elements|labels|forms|images|links|anchors|scripts|embeds|plugins|cssRules|styleSheets)$|\.getElementsBy\w+\(.*\)$/.test(iterable);
                const body = f.src.slice(loop.node.body.start, loop.node.body.end);
                const esc = iterable.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
                const changed = new RegExp(`(^|[^\\w.])${esc}\\.(splice|push|pop|shift|unshift|delete|add|clear|set|sort|reverse|fill|copyWithin)\\(`).test(body);
                return [!live && !changed, `for-of over a copy of ${iterable}: ${live ? 'a live DOM collection, the copy is needed' : changed ? 'changed by the loop, the copy is needed' : 'not live, not changed by the loop'}`];
            }
            if (/accepts an iterable/.test(item.message)) {
                // `new Set([...x])`, `Promise.all([...x])`: the array of the spread is the only argument of a call taking an iterable
                const call = all.find((x) => (x.node.type === 'NewExpression' || x.node.type === 'CallExpression') && x.node.arguments.length === 1 && x.node.arguments[0] === sp.parent);
                ok = !!call && inArray && sp.parent.elements.length === 1;
                how = call ? `the only argument of ${call.node.callee.type === 'Identifier' ? call.node.callee.name : call.node.callee.property.name}` : 'not the argument of a call';
            }
            return [ok, `spread of ${how} ${inArray ? 'in an array literal of ' + sp.parent.elements.length + ' element(s)' : 'in ' + (sp.parent && sp.parent.type)}`];
        }
        case 'no-useless-fallback-in-spread': {
            const sp = all.filter((x) => x.node.type === 'SpreadElement' && x.node.start <= offset && offset < x.node.end).pop();
            const arg = sp && unparen(sp.node.argument);
            const ok = !!arg && arg.type === 'LogicalExpression' && ['||', '??'].includes(arg.operator) && unparen(arg.right).type === 'ObjectExpression' && unparen(arg.right).properties.length === 0 && sp.parent.type === 'ObjectExpression';
            return [ok, arg ? `{...(${arg.type} ${arg.operator} ${unparen(arg.right || {}).type})}` : 'no spread at the position'];
        }
        case 'no-self-assign': {
            const as = all.filter((x) => x.node.type === 'AssignmentExpression' && x.node.start <= offset && offset < x.node.end).pop();
            if (!as) return [false, 'no assignment at the position'];
            const text = (n) => f.src.slice(n.start, n.end).replace(/\s+/g, '');
            return [as.node.operator === '=' && text(as.node.left) === text(unparen(as.node.right)), `${f.src.slice(as.node.start, as.node.end).slice(0, 80)}`];
        }
        case 'no-cond-assign': {
            const as = all.filter((x) => x.node.type === 'AssignmentExpression' && x.node.start <= offset && offset < x.node.end).pop();
            if (!as) return [false, 'no assignment at the position'];
            const test = [...as.ancestors, as.parent].reverse().find((a) => ['IfStatement', 'WhileStatement', 'DoWhileStatement', 'ForStatement', 'ConditionalExpression'].includes(a.type));
            return [!!test && test.test && test.test.start <= as.node.start && as.node.end <= test.test.end, `assignment in the test of ${test && test.type}`];
        }
        case 'no-async-promise-executor': {
            const n = all.filter((x) => x.node.type === 'NewExpression' && x.node.start <= offset && offset < x.node.end).pop();
            const exec = n && unparen(n.node.arguments[0]);
            return [!!n && n.node.callee.name === 'Promise' && !!exec && exec.async === true, `new ${n && n.node.callee.name}(${exec && (exec.async ? 'async ' : '') + exec.type})`];
        }
        case 'no-invalid-remove-event-listener': {
            const call = all.filter((x) => x.node.type === 'CallExpression' && x.node.start <= offset && offset < x.node.end && unparen(x.node.callee).property && unparen(x.node.callee).property.name === 'removeEventListener').pop();
            const listener = call && unparen(call.node.arguments[1]);
            const ok = !!listener && (FUNCTIONS.has(listener.type) || (listener.type === 'CallExpression' && unparen(listener.callee).property && unparen(listener.callee).property.name === 'bind'));
            return [ok, `removeEventListener(_, ${listener ? (listener.type === 'CallExpression' ? '<x>.bind(...)' : listener.type) : '?'}): a new function, never the one added`];
        }
        case 'no-func-assign': {
            const fname = (item.message.match(/- (\w+) is re-assigned/) || [])[1] || name;
            const decl = all.find((x) => x.node.type === 'FunctionDeclaration' && x.node.id && x.node.id.name === fname);
            const as = all.filter((x) => x.node.type === 'AssignmentExpression' && unparen(x.node.left).type === 'Identifier' && unparen(x.node.left).name === fname);
            return [!!decl && as.length > 0, `function ${fname} declared: ${!!decl}, assigned ${as.length} time(s)`];
        }
        case 'no-import-assign': {
            const as = all.filter((x) => x.node.type === 'AssignmentExpression' && x.node.start <= offset && offset < x.node.end).pop()
                || all.filter((x) => ['AssignmentExpression', 'UpdateExpression'].includes(x.node.type) && x.node.start <= offset && offset < x.node.end).pop();
            if (!as) return [false, 'no assignment at the position'];
            const target = unparen(as.node.left || as.node.argument);
            const base = target.type === 'MemberExpression' ? unparen(target.object) : target;
            const imported = all.find((x) => x.node.type === 'ImportDeclaration' && x.node.specifiers.some((s) => s.local.name === base.name && (target.type === 'Identifier' || s.type === 'ImportNamespaceSpecifier')));
            return [!!imported, `${f.src.slice(as.node.start, as.node.end).slice(0, 60)}: ${base.name} imported: ${!!imported}`];
        }
        case 'no-unassigned-vars': {
            const decl = all.find((x) => x.node.type === 'VariableDeclarator' && x.node.id.type === 'Identifier' && x.node.id.name === name && x.node.id.start === offset);
            if (!decl) return [false, `no declaration of ${name} at the position`];
            const scope = [...decl.ancestors].reverse().find((a) => ['BlockStatement', 'Program', 'ForStatement', 'SwitchStatement', 'StaticBlock'].includes(a.type) || FUNCTIONS.has(a.type));
            const refs = references(scope, name).filter((r) => r.node !== decl.node.id);
            const writes = refs.filter((r) => r.kind === 'write').length + all.filter((x) => x.node.type === 'UpdateExpression' && x.node.argument.type === 'Identifier' && x.node.argument.name === name).length;
            return [!decl.node.init && writes === 0, `let ${name} without initializer: ${!decl.node.init}, assigned ${writes} time(s), read ${refs.filter((r) => r.kind === 'read').length} time(s)`];
        }
        case 'constructor-super': {
            const m = all.filter((x) => x.node.type === 'MethodDefinition' && x.node.kind === 'constructor' && x.node.start <= offset && offset < x.node.end).pop()
                || all.filter((x) => x.node.type === 'MethodDefinition' && x.node.kind === 'constructor').find((x) => Math.abs(x.node.start - offset) < 40);
            if (!m) return [false, 'no constructor at the position'];
            const cls = [...m.ancestors].reverse().find((a) => a.type === 'ClassBody');
            const klass = [...m.ancestors].reverse().find((a) => a.type === 'ClassDeclaration' || a.type === 'ClassExpression');
            const calls = [...nodes(m.node.value.body)].filter((x) => x.node.type === 'CallExpression' && x.node.callee.type === 'Super').length;
            // a derived constructor returning an object needs no super() (ECMAScript [[Construct]]): its own returns
            const returnsObject = [...nodes(m.node.value.body)].some((x) => x.node.type === 'ReturnStatement' && x.node.argument
                && !x.ancestors.slice(x.ancestors.indexOf(m.node.value.body) + 1).some((a) => FUNCTIONS.has(a.type))
                && !(x.node.argument.type === 'Literal' || (x.node.argument.type === 'Identifier' && x.node.argument.name === 'undefined')));
            return [!!klass && !!klass.superClass && calls === 0 && !returnsObject, `class extends ${klass && klass.superClass ? f.src.slice(klass.superClass.start, klass.superClass.end) : 'nothing'}, super() calls in the constructor: ${calls}${returnsObject ? ', returns an object: no super() needed' : ''}`];
        }
        case 'no-empty-file': {
            const code = f.ast.body.filter((s) => !(s.type === 'ExpressionStatement' && s.directive));
            return [code.length === 0, `${f.ast.body.length} statement(s), ${code.length} that are not directives`];
        }
        case 'no-constant-condition': case 'no-constant-binary-expression': case 'no-extra-boolean-cast': case 'no-sparse-arrays':
        case 'no-useless-rename': case 'no-unnecessary-await': case 'no-loss-of-precision': case 'no-thenable':
        case 'no-single-promise-in-promise-methods': {
            const line = f.src.slice(f.lineStarts[item.range.start.line], f.lineStarts[item.range.start.line + 1] || f.src.length).trim();
            const n = all.filter((x) => x.node.start === offset).map((x) => x.node);
            const node = n[0];
            const text = node ? f.src.slice(node.start, node.end) : '';
            const checks = {
                'no-constant-condition': () => /^(?:true|false|\d+|'[^']*'|"[^"]*"|null|undefined)$/.test(text.replace(/[()]/g, '').trim()) || (node && ['ObjectExpression', 'ArrayExpression', 'ArrowFunctionExpression', 'FunctionExpression', 'Literal'].includes(unparen(node).type)),
                'no-constant-binary-expression': () => { const b = all.find((x) => x.node.type === 'LogicalExpression' && x.node.start <= offset && offset < x.node.end && unparen(x.node.left).start <= offset); const l = b && unparen(b.node.left); return !!l && (['Literal', 'ObjectExpression', 'ArrayExpression', 'ArrowFunctionExpression', 'FunctionExpression', 'ClassExpression', 'NewExpression', 'TemplateLiteral'].includes(l.type) || (l.type === 'UnaryExpression' && l.operator === 'void') || (l.type === 'Identifier' && l.name === 'undefined')); },
                'no-extra-boolean-cast': () => /^!!|^Boolean\(/.test(text) && all.some((x) => (['IfStatement', 'WhileStatement', 'DoWhileStatement', 'ConditionalExpression', 'ForStatement'].includes(x.node.type) && x.node.test && unparen(x.node.test).start === offset) || (x.node.type === 'UnaryExpression' && x.node.operator === '!' && unparen(x.node.argument).start === offset)),
                'no-sparse-arrays': () => all.some((x) => x.node.type === 'ArrayExpression' && x.node.start <= offset && offset < x.node.end && x.node.elements.includes(null)),
                'no-useless-rename': () => all.some((x) => x.node.start <= offset && offset < x.node.end && ((x.node.type === 'Property' && !x.node.shorthand && !x.node.computed && x.node.key.type === 'Identifier' && unparen(x.node.value).type === 'Identifier' && x.node.key.name === unparen(x.node.value).name) || ((x.node.type === 'ImportSpecifier' || x.node.type === 'ExportSpecifier') && (x.node.imported || x.node.local).name === (x.node.local || x.node.exported).name && f.src.slice(x.node.start, x.node.end).includes(' as ')))),
                'no-unnecessary-await': () => all.some((x) => x.node.type === 'AwaitExpression' && x.node.start <= offset && offset < x.node.end && ['Literal', 'ArrayExpression', 'ObjectExpression', 'TemplateLiteral', 'BinaryExpression', 'UnaryExpression', 'AwaitExpression'].includes(unparen(x.node.argument).type)),
                'no-loss-of-precision': () => node && node.type === 'Literal' && typeof node.value === 'number' && String(node.value) !== node.raw.replace(/_/g, '') && Number(node.raw) !== Number(String(BigInt(node.raw.split('.')[0].replace(/_/g, '')))) ,
                'no-thenable': () => all.some((x) => x.node.start <= offset && offset < x.node.end && (x.node.type === 'Property' || x.node.type === 'MethodDefinition' || x.node.type === 'PropertyDefinition') && !x.node.computed && (x.node.key.name === 'then' || x.node.key.value === 'then')),
                'no-single-promise-in-promise-methods': () => all.some((x) => x.node.type === 'CallExpression' && x.node.start <= offset && offset < x.node.end && unparen(x.node.callee).type === 'MemberExpression' && unparen(x.node.callee).object.name === 'Promise' && x.node.arguments.length === 1 && x.node.arguments[0].type === 'ArrayExpression' && x.node.arguments[0].elements.length === 1),
            };
            return [!!checks[rule](), `${line.slice(0, 100)}`];
        }
    }
    return [false, `rule ${rule} not checked`];
}

// MUTATE=1: each diagnostic whose rule has a clear counter-case is changed so that the statement of the rule becomes
// false there, and must then be NO: a read of the unused name added in its scope, the unused expression made a call's
// argument (`void (x)`), a second argument given to `new Array(n)`, the useless backslash removed
if (process.env.MUTATE) {
    const tallies = {};
    const failures = [];
    for (const item of items) {
        const rule = String(item.code).replace(/^oxc_\w+\((.*)\)$/, '$1');
        const f = parse(item.path);
        if (!f.ast) continue;
        const offset = f.lineStarts[item.range.start.line] + item.range.start.character;
        let text = null;
        const name = (item.message.match(/'([^']*)'/) || [])[1];
        const all = [...nodes(f.ast)];
        if (rule === 'no-unused-vars') {
            const id = all.find((x) => x.node.type === 'Identifier' && x.node.start === offset && x.node.name === name);
            const owner = id && [...id.ancestors, id.parent].reverse().find((a) => FUNCTIONS.has(a.type) || a.type === 'CatchClause' || a.type === 'VariableDeclaration');
            if (owner) {
                const at = owner.type === 'VariableDeclaration' ? owner.end : (owner.body.type === 'BlockStatement' ? owner.body.start + 1 : -1);
                if (at > offset) text = f.src.slice(0, at) + ` void ${name};` + f.src.slice(at);
            }
        } else if (rule === 'no-unused-expressions') {
            const st = all.find((x) => x.node.type === 'ExpressionStatement' && x.node.start === offset);
            if (st) text = f.src.slice(0, st.node.start) + 'void (' + f.src.slice(st.node.expression.start, st.node.expression.end) + ')' + f.src.slice(st.node.expression.end);
        } else if (rule === 'no-new-array') {
            const n = all.find((x) => x.node.type === 'NewExpression' && x.node.start === offset);
            if (n && n.node.arguments.length === 1) text = f.src.slice(0, n.node.arguments[0].end) + ', 0' + f.src.slice(n.node.arguments[0].end);
        } else if (rule === 'no-useless-escape') {
            const bs = f.src[offset] === '\\' ? offset : f.src[offset - 1] === '\\' ? offset - 1 : -1;
            if (bs >= 0) text = f.src.slice(0, bs) + f.src.slice(bs + 1);
        }
        if (text === null) continue;
        let verdict;
        try { [verdict] = check(item, text); } catch (e) { verdict = false; }
        for (const k of [...parsed.keys()]) if (k.includes('#')) parsed.delete(k);
        const t = (tallies[rule] = tallies[rule] || [0, 0]);
        t[0]++;
        if (verdict) { t[1]++; failures.push(`${item.path.split('.odoo-src/').pop()}:${item.range.start.line + 1} ${rule}`); }
    }
    const lines = Object.entries(tallies).map(([r, [n, still]]) => `# ${r}: ${n} changed, still OK ${still}`);
    fs.writeFileSync(process.argv[3], [`# acorn ${acorn.version}, the statement of the rule made false at each place: still OK ${failures.length} (0 expected)`, ...lines, ...failures].join('\n') + '\n');
    console.log(lines.join('\n'));
    process.exit(0);
}
const out = [];
const counts = {};
for (const item of items) {
    let ok, text;
    try { [ok, text] = check(item); } catch (e) { ok = false; text = `error: ${e.message}`; }
    const rule = String(item.code);
    counts[rule] = counts[rule] || [0, 0];
    counts[rule][ok ? 0 : 1]++;
    out.push(`${ok ? 'OK' : 'NO'} ${item.path.split('.odoo-src/').pop()}:${item.range.start.line + 1}:${item.range.start.character + 1} ${rule} | ${item.message.split(' - ')[0]} | ${text}`);
}
const summary = Object.entries(counts).sort((a, b) => b[1][0] + b[1][1] - a[1][0] - a[1][1]).map(([r, [y, n]]) => `# ${r}: ${y} OK, ${n} NO`);
const total = Object.values(counts).reduce((a, [y, n]) => [a[0] + y, a[1] + n], [0, 0]);
fs.writeFileSync(process.argv[3], [`# ${items.length} lint diagnostics checked with acorn ${acorn.version}: ${total[0]} OK, ${total[1]} NO`, ...summary, ...out].join('\n') + '\n');
console.log(`${items.length} checked with acorn ${acorn.version}: ${total[0]} OK, ${total[1]} NO`);
console.log(summary.join('\n'));
