# verify_all.py <version> <diff file> [details out] [items out]: classify every difference (A = base only, B = new only);
# the items (JSON) are what odoo_oracle.py checks with Odoo itself
import ast, os, re, sys, csv, collections, json
PROOF = []
v, diff_path = sys.argv[1], sys.argv[2]
root = os.path.join(os.path.expanduser(os.environ.get('ODOO_SRC_ROOT', '~/odoo_linter/.odoo-src')), v); major = int(v.split('.')[0])
mans, paths = {}, {}
for base in [root + '/odoo/addons', root + '/addons']:
    for n in os.listdir(base):
        p = f'{base}/{n}/__manifest__.py'
        if n not in mans and os.path.isfile(p):
            try: mans[n] = ast.literal_eval(open(p).read()); paths[n] = f'{base}/{n}'
            except Exception: pass
_cl = {}
def closure(roots):
    key = tuple(sorted(roots))
    if key in _cl: return _cl[key]
    c = set(); q = list(roots) + ['base']
    while True:
        while q:
            n = q.pop()
            if n in c or n not in mans: continue
            c.add(n); q.extend(mans[n].get('depends', []))
        added = False
        for n, m in mans.items():
            if n in c: continue
            ai = m.get('auto_install', False)
            if not ai or (major >= 18 and m.get('countries')): continue
            trig = m.get('depends', []) if ai is True else ai
            if all(t in c for t in trig): q.append(n); added = True
        if not added: break
    _cl[key] = c; return c
def why_installed(roots, target):
    """the chain by which installing `roots` installs `target`, as Odoo does (or None)"""
    parent = {r: None for r in list(roots) + ['base']}
    order = list(parent)
    c = set()
    while True:
        i = 0
        while i < len(order):
            n = order[i]; i += 1
            if n in c or n not in mans: continue
            c.add(n)
            for d in mans[n].get('depends', []):
                if d not in parent: parent[d] = (n, 'depends'); order.append(d)
        added = False
        for n, m in mans.items():
            if n in c or n in parent and parent[n] is None: continue
            ai = m.get('auto_install', False)
            if not ai or (major >= 18 and m.get('countries')): continue
            trig = m.get('depends', []) if ai is True else ai
            if all(t in c for t in trig) and n not in c:
                parent[n] = (','.join(trig), f'auto_install {trig if ai is not True else "True"}'); order.append(n); added = True
        if not added: break
    if target not in c: return None
    chain = [target]; n = target
    while parent.get(n):
        src, kind = parent[n]; chain.append(f'<-[{kind}]- {src}'); n = src.split(',')[0]
    return ' '.join(chain)

def module_of(path):
    best = None
    for n, p in paths.items():
        if path.startswith(p + '/') and (best is None or len(p) > len(paths[best])): best = n
    return best
src = {}
for n, p in paths.items():
    for dp, _, fs in os.walk(p):
        for f in fs:
            if f.endswith(('.py', '.xml', '.csv')): src[os.path.join(dp, f)] = n
def text(fp):
    try: return open(fp, errors='ignore').read()
    except Exception: return ''
models_of, members_of, fields_of = collections.defaultdict(set), collections.defaultdict(set), collections.defaultdict(set)
declared_ids, updated_ids, model_names = set(), set(), set()
# fields per (model, name): the modules whose classes of the model (_name or _inherit) declare it
model_fields = collections.defaultdict(set)
def scan_classes(fp, n, t):
    for block in re.split(r"\nclass ", t)[1:]:
        names = re.findall(r"^\s+_(?:name|inherit)\s*=\s*\[?\s*['\"]([\w.]+)['\"]", block, re.M)
        names += re.findall(r"^\s+_inherit\s*=\s*\[([^\]]*)\]", block, re.M) and re.findall(r"['\"]([\w.]+)['\"]", re.findall(r"^\s+_inherit\s*=\s*\[([^\]]*)\]", block, re.M)[0]) or []
        for f in re.findall(r"^    (\w+)\s*=\s*fields\.", block, re.M):
            for m in set(names): model_fields[(m, f)].add(n)
for fp, n in src.items():
    t = text(fp)
    if fp.endswith('.py'):
        if '/tests/' not in fp:
            for m in re.finditer(r"^\s+_name\s*=\s*['\"]([\w.]+)['\"]", t, re.M): models_of[m.group(1)].add(n); model_names.add(m.group(1))
            # the members of the model classes only (a class with `_name` or `_inherit`): a method of the same name in a
            # controller or a tool class is not a member of a model
            for block in re.split(r"\nclass ", t)[1:]:
                if not re.search(r"^\s+_(?:name|inherit)\s*=", block, re.M): continue
                for m in re.finditer(r"^    def (\w+)\(", block, re.M): members_of[m.group(1)].add(n)
                for m in re.finditer(r"^    (\w+)\s*=\s*fields\.", block, re.M): members_of[m.group(1)].add(n); fields_of[m.group(1)].add(n)
            scan_classes(fp, n, t)
    if fp.endswith('.xml') and '/static/' not in fp:
        for m in re.finditer(r'\bid="([\w.\-]+)"', t): i = m.group(1); declared_ids.add(i if '.' in i else f'{n}.{i}')
    if fp.endswith('.csv') and '/static/' not in fp:
        try:
            rows = list(csv.reader(open(fp, errors='ignore')))
            if rows and rows[0] and rows[0][0] == 'id':
                for r in rows[1:]:
                    if r: declared_ids.add(r[0] if '.' in r[0] else f'{n}.{r[0]}')
        except Exception: pass
    if '_update_xmlids' in t:
        for m in re.finditer(r"['\"]xml_id['\"]\s*:[^\n]*?['\"](\w+\.\w+)['\"]", t): updated_ids.add(m.group(1))
# the JS classes extended (`extends X`): how many files extend each
_extended = None
def extended(name):
    global _extended
    if _extended is None:
        _extended = collections.Counter()
        for base in (root + '/addons', root + '/odoo/addons'):
            for dp, _, fs in os.walk(base):
                for f in fs:
                    if f.endswith('.js'):
                        for c in set(re.findall(r"\bextends (\w+)", text(os.path.join(dp, f)))): _extended[c] += 1
    return _extended[name]
template_ids = collections.defaultdict(set)   # module -> the ids of its <template>
for fp, n in src.items():
    if fp.endswith('.xml') and '/static/' not in fp:
        for m in re.finditer(r'<template\s[^>]*\bid="([\w.]+)"', text(fp)): template_ids[n].add(m.group(1).split('.')[-1])
FUNC = re.compile(r"^(\s*)(async )?def (\w+)\(")
def enclosing(lines, line):
    """the def the line is in: the nearest one above, less indented than the line"""
    indent = len(lines[line]) - len(lines[line].lstrip())
    i = line
    while i > 0:
        m = FUNC.match(lines[i])
        if m and len(m.group(1)) < indent: return i
        i -= 1
    return i
def guarded_modules(s):
    """the modules a string in a check stands for: a module, `base.module_<m>`, an XML id `m.x`, a model, a field"""
    out = set()
    if s in mans: out.add(s)
    if s.startswith('base.module_') and s[12:] in mans: out.add(s[12:])
    if '.' in s and s.split('.')[0] in mans: out.add(s.split('.')[0])
    out |= models_of.get(s, set()) | fields_of.get(s, set())
    return out
def strings(s): return re.findall(r"['\"]([\w.\-]+)['\"]", s)
def guard(lines, line, own, targets, subject, tests):
    found = guard_in(lines, line, own, targets, subject, tests)
    # a function nested in another one: the checks of the outer function before it count too
    f = enclosing(lines, line)
    while not found and FUNC.match(lines[f]) and len(FUNC.match(lines[f]).group(1)) > 4:
        found = guard_in(lines, f, own, targets, subject, tests)
        f = enclosing(lines, f)
    return found

def guard_in(lines, line, own, targets, subject, tests):
    """the line only runs when one of `targets` is installed: a check before it in its function (an enclosing if,
    or an if that exits), through variables assigned before; in tests also skipTest/ensure_installed, setUp of the class"""
    start = enclosing(lines, line)
    body = lines[start:line + 1]
    indent = len(lines[line]) - len(lines[line].lstrip())
    assigned = {}
    for l in lines[start:line]:
        m = re.match(r"\s*(\w+)\s*=\s*(.+)$", l)
        if m: assigned[m.group(1)] = m.group(2)
    def is_check(cond):
        words = set(re.findall(r"\b\w+\b", cond))
        exp = cond + ' ' + ' '.join(assigned[w] for w in words if w in assigned)
        for s in strings(exp):
            if s == subject or s in targets or s.split('.')[0] in targets and '.' in s: PROOF.append({'string': s}); return True
            for g in sorted(guarded_modules(s)):
                if set(targets) & closure([own, g]): PROOF.append({'string': s, 'module': g}); return True
        return False
    cand = []
    k = line - 1
    cur = indent
    while k > start:
        l = lines[k]; ind = len(l) - len(l.lstrip())
        if l.strip():
            if ind < cur and re.match(r"\s*(if|elif|while)\b|\s*and\b|\s*or\b|\s*\(", l): cand.append(l)
            if ind < cur and l.strip().startswith(('if ', 'elif ', 'else')): cur = ind
            if ind <= indent and re.match(r"\s*if\b", l):
                # an if that exits before
                blk = []
                j = k + 1
                while j < line and (not lines[j].strip() or len(lines[j]) - len(lines[j].lstrip()) > ind): blk.append(lines[j]); j += 1
                if blk and re.match(r"\s*(return|raise|continue)\b|.*skipTest\(", [b for b in blk if b.strip()][-1]): cand.append(l + ' ' + ' '.join(blk))
        k -= 1
    # multi-line conditions: join from the if to the colon
    conds = []
    for c in cand: conds.append(c)
    for k in range(start, line):
        if re.match(r"\s*(if|elif)\b", lines[k]) and not lines[k].rstrip().endswith(':'):
            j = k; acc = ''
            while j < line and not lines[j].rstrip().endswith(':'): acc += lines[j]; j += 1
            if j < line: acc += lines[j]
            if j < line and len(lines[line]) - len(lines[line].lstrip()) > len(lines[k]) - len(lines[k].lstrip()): conds.append(acc)
    if any(is_check(c) for c in conds): return 'runtime check of the module before it'
    if tests:
        for c in conds:
            for mm in re.finditer(r"_get\(['\"](\w+)['\"]\)|'name', '=', '(\w+)'", c):
                name = mm.group(1) or mm.group(2)
                if name not in mans: return f'test: check of module {name}, not in the community sources (Enterprise): what it installs is unknown here'
    if tests:
        tb = '\n'.join(body)
        # try: <check that raises without the module> except ...: skipTest
        for k in range(start, line):
            if lines[k].strip() == 'try:':
                e = k + 1
                while e < line and not lines[e].strip().startswith('except'): e += 1
                if e < line and any('skipTest' in lines[x] for x in range(e, min(e + 3, line))) and any(is_check(lines[x]) for x in range(k, e)):
                    return 'test: skipTest when a try fails'
        # the test function calling this helper, or the class setUp, checks it
        for m in re.finditer(r"ensure_installed\(\s*['\"](\w+)['\"]", tb):
            if set(targets) & closure([own, m.group(1)]) or m.group(1) in targets: PROOF.append({'string': m.group(1), 'module': m.group(1)}); return 'test: ensure_installed'
        for k in range(start, line):
            if re.search(r"skipTest|SkipTest", lines[k]) and any(is_check(lines[j]) for j in range(max(start, k - 3), k + 1)): return 'test: skipTest after a check'
        # setUp / setUpClass of the class
        c = line
        while c > 0 and not lines[c].startswith('class '): c -= 1
        for k in range(c, start):
            if re.match(r"\s+def setUp", lines[k]):
                e = k + 1
                while e < len(lines) and not FUNC.match(lines[e]): e += 1
                for j in range(k, e):
                    if re.search(r"skipTest|SkipTest", lines[j]) and any(is_check(lines[x]) for x in range(max(k, j - 3), j + 1)): return 'test: skipped in setUp'
    return None
res = collections.Counter(); open_cases = []; details = []; items = []
for raw in open(diff_path):
    m = re.match(r"([AB]) only file://(\S+) \((\d+), (\d+), (\d+), (\d+), '([^']+)', \d, (.*)\)$", raw.strip())
    if not m: continue
    side, path, sl, sc, el, ec, code, msg = m.group(1), m.group(2), *map(int, m.group(3, 4, 5, 6)), m.group(7), m.group(8)
    PROOF.clear(); item = {}
    lines = text(path).split('\n'); own = module_of(path); tests = '/tests/' in path
    snippet = lines[sl][sc:ec] if sl == el else lines[sl][sc:]
    reason = None; evidence = lines[sl].strip()[:140]
    if code == 'OLS01007' and '__class__' in msg:
        reason = '__class__(...) is the constructor (the property setter of typeshed hid the getter)'
    elif code == 'OLS02001':
        k = sl
        while k > 0 and not re.search(r"os\.name|sys\.platform", lines[k]): k -= 1
        if re.search(r"os\.name\s*[!=]=\s*'nt'|sys\.platform", lines[k]): reason = "import under a platform condition (os.name == 'nt') false on Linux"
    elif code == 'OLS05001':
        xid = re.sub(r"^ref=", "", snippet.strip()).strip("'\" ")
        if 'ref(' in xid: xid = re.search(r"ref\(['\"]([^'\"]+)", xid).group(1)
        if '.' not in xid: xid = f'{own}.{xid}'
        mod, _, name = xid.partition('.')
        item['xid'] = xid
        if xid in declared_ids: reason = 'xml id declared'
        elif xid in updated_ids:
            reason = 'xml id created by _update_xmlids'
            evidence = xid + ' in ' + next((fp.split('.odoo-src/')[-1] for fp in src if '_update_xmlids' in text(fp) and xid.split('.')[1] in text(fp)), '?')
        elif any(name.endswith('_' + p.replace('.', '_')) and f"{mod}.{name[:-len(p) - 1]}" in declared_ids for p in model_names): reason = 'xml id of an _inherits parent record'
        elif re.fullmatch(r"field_(\w+?)__(\w+)", name) and any(re.fullmatch(r"field_(\w+?)__(\w+)", name).group(1) == mn.replace('.', '_') and mod in model_fields.get((mn, re.fullmatch(r"field_(\w+?)__(\w+)", name).group(2)), set()) for mn in model_names):
            reason = 'xml id built by the registry for a field (field_<model>__<field>)'
    elif code == 'OLS06000':
        k = sl
        while k > 0 and not re.match(r"\s*(export )?(default )?class \w+", lines[k]): k -= 1
        cls = re.search(r"class (\w+)", lines[k]).group(1) if re.search(r"class (\w+)", lines[k]) else '?'
        name = re.search(r'static template = "([^"]*)"', lines[sl])
        if name and name.group(1) == '':
            reason = 'abstract component: static template = "" (never rendered itself, its subclasses set the template)'
            evidence = f"{cls}: extended in {extended(cls)} files of Odoo"
        elif name and re.search(r"templates\s*:\s*\{[^}]*?\[?['\"]" + re.escape(name.group(1)) + r"['\"]\]?\s*:", text(path), re.S):
            reason = 'template registered by the file at run time (templates: {...} of a test helper)'
            evidence = f"{name.group(1)} in templates: {{...}} of {os.path.basename(path)}"
    elif code == 'OLS05073':
        t = snippet.strip("'\" ")
        mod, _, tid = t.partition('.')
        if own and mod in closure([own]) and tid in template_ids.get(mod, set()):
            reason = 'template of a module installed with the module (auto_install), found once built'
            evidence = why_installed([own], mod) + f"; <template id=\"{tid}\"> in {mod}"; item['xid'] = t
    elif code == 'OLS05056':
        model = re.findall(r"'([^']+)'", msg)[0]
        if '-' in model and model.split('-')[0] in model_names:
            reason = "the model of a CSV file is its name up to the first '-' (Odoo's convert_csv_import)"
            csv_path = path if path.endswith('.csv') else next((fp for fp in [os.path.join(os.path.dirname(path), 'data', model + '.csv')] if os.path.exists(fp)), None)
            first = next(csv.reader(open(csv_path)), None) and list(csv.reader(open(csv_path)))[1][0] if csv_path else None
            evidence = f"{model} -> {model.split('-')[0]}"
            if first: item['xid'] = first if '.' in first else f"{own}.{first}"; item['csv_model'] = model.split('-')[0]
    elif code == 'oxc_unicorn(no-useless-spread)' and side == 'A':
        rest = text(path).split('\n'); src_text = '\n'.join(rest)
        off = sum(len(l) + 1 for l in rest[:sl]) + sc
        # the spread argument, up to the `]` that ends it (calls and brackets inside it)
        depth, k, x = 0, off + 3, None
        while k < len(src_text):
            ch = src_text[k]
            if ch in '([{': depth += 1
            elif ch in ')}' or (ch == ']' and depth > 0): depth -= 1
            elif ch == ']' and depth == 0: x = src_text[off + 3:k].strip(); break
            k += 1
        m = re.match(r"\]\s*\)", src_text[k:]) if x else None
        if m:
            if re.search(r"\.(childNodes|children|classList|relList|attributes|options|selectedOptions|rows|cells|tBodies|elements|labels|forms|images|links|anchors|scripts|embeds|plugins|cssRules|styleSheets)$|\.getElementsBy\w+\(.*\)$", x):
                reason = 'the copy is needed: a live DOM collection iterated by the loop'; evidence = f"for (... of [...{x}])"
            else:
                body = src_text[k + m.end():][:3000]
                if re.search(r"(^|[^\w.$])" + re.escape(x) + r"\.(splice|push|pop|shift|unshift|sort|reverse|fill|copyWithin|delete|add|clear)\(", body):
                    reason = 'the copy is needed: the loop changes what it copies'; evidence = f"for (... of [...{x}]) with {x}.<change>(...) in the loop"
    elif code == 'oxc_eslint(constructor-super)' and side == 'A':
        if re.search(r"^\s{8}return\s+(?!;|undefined|null)\S", '\n'.join(lines[sl:sl + 40]), re.M):
            reason = 'a derived constructor returning an object needs no super()'; evidence = next((l.strip() for l in lines[sl:sl + 40] if l.strip().startswith('return ')), '')
    elif code == 'OLS03030' and side == 'B':
        k = sl
        while k > sl - 3 and 'assertRaises' not in lines[k]: k -= 1
        if 'assertRaises' in lines[k]: reason = 'NEW: invalid Properties path, in a test asserting that Odoo raises on it'
    elif code in ('OLS03001', 'OLS03003', 'OLS03028', 'OLS06001', 'OLS03011', 'OLS03019', 'OLS03014'):
        if code == 'OLS03001':
            mm = re.search(r"['\"]([\w.]+)['\"]", snippet); subject = mm.group(1) if mm else ''
            targets = models_of.get(subject, set())
        elif code in ('OLS03003', 'OLS06001'):
            targets = {msg.strip("'\"").split()[0]} if code == 'OLS03003' else {re.findall(r"'(\w+)'", msg)[0]}
            subject = next(iter(targets))
        elif code == 'OLS03028':
            subject = re.findall(r"'(\w+)'", msg)[0]; targets = members_of.get(subject, set()) - {own}
        else:
            subject = snippet.strip("'\" ").split('.')[-1]
            if code == 'OLS03011': subject = re.search(r"field: (\w+)", msg).group(1)
            targets = fields_of.get(subject, set()) or members_of.get(subject, set())
            if code == 'OLS03014':
                # the model of the create/write the dict is given to, when written as env['model']
                for k in range(sl, max(0, sl - 25), -1):
                    mm = re.search(r"env\[['\"]([\w.]+)['\"]\][^\n]*\.(create|write)\(", lines[k])
                    if mm:
                        item['model'] = mm.group(1)
                        targets = model_fields.get((mm.group(1), subject), set()) or targets
                        break
            if code == 'OLS03019':
                fm = re.search(r"record\.(\w+)\s*=", lines[sl]); subject = fm.group(1) if fm else subject
                meth = lines[enclosing(lines, sl)]; mm = FUNC.match(meth); targets = {n for fp, n in src.items() if fp.endswith('.py') and re.search(rf"{subject}\s*=\s*fields\.[^\n]*compute=['\"]{mm.group(3)}['\"]", text(fp))}
        item.update(subject=subject, targets=sorted(targets))
        cl = closure([own]) if own else set()
        if targets & cl:
            reason = 'installed with the module (depends + auto_install + their depends)'
            t = sorted(targets & cl)[0]
            evidence = why_installed([own], t); item['installed'] = t
        else:
            g = guard(lines, sl, own, targets, subject, tests)
            if g:
                reason = g; item['proof'] = PROOF[-1] if PROOF else None
                evidence = ' | '.join(f"{k + 1}: {lines[k].strip()[:100]}" for k in range(max(0, sl - 60), sl) if re.search(r"skipTest|SkipTest|ensure_installed|ir\.module\.module|hasattr|in self\.env|in cls\.env|_fields|_installed\(|base\.module_|has_group|^\s*if .*['\"]", lines[k]))[-300:]
            elif side == 'B' and code == 'OLS03028':
                f = enclosing(lines, sl); fm = FUNC.match(lines[f])
                if fm and fm.group(3) == subject and f'super().{subject}' in snippet:
                    base_supers = [n for fp, n in src.items() if n in targets and fp.endswith('.py') and re.search(rf"def {subject}\([\s\S]*?super\(\)\.{subject}", text(fp))]
                    reason = f"NEW: override with super() of a method only defined in {sorted(targets)}, none installed with {own}: without a dependency the override is skipped or (if the base chains super) fails, depending on load order; base reported the same pattern; new because it is inside [*...]"
    if reason is None and side == 'A' and own is None and 'odoo_bot_18' not in path:
        reason = 'file of Odoo outside the tracked folder (diagnostics only for the workspace)'
    res[(side, code, reason or 'OPEN')] += 1
    details.append(f"{side} {code} {path.split('.odoo-src/')[-1]}:{sl + 1} | {reason or 'OPEN'} | {evidence}")
    items.append(dict(item, side=side, code=code, file=path.split('.odoo-src/')[-1], line=sl + 1, col=sc, own=own, reason=reason, message=msg, snippet=lines[sl].strip()[:200]))
    if reason is None: open_cases.append(raw.strip()[:200])
for (side, code, reason), n in sorted(res.items()): print(f"  {side} {code:10} {n:4}  {reason}")
for c in open_cases: print('   OPEN', c)
print('  open:', len(open_cases))
if len(sys.argv) > 3:
    open(sys.argv[3], 'w').write('\n'.join(details) + '\n')
if len(sys.argv) > 4:
    json.dump(items, open(sys.argv[4], 'w'), indent=0)
