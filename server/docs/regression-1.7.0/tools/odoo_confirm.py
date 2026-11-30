# odoo_confirm.py <version> <items.json> <facts dir> [out]: every difference of the regression (verify_all.py items) checked
# with what Odoo itself answered (e2e/odoo_facts.sh, e2e/odoo_platform.sh): one line each, OK or NO, with Odoo's answers.
# The checks are chosen by the code of the diagnostic, not by the reason the verifier gave: every explanation Odoo's
# facts give is listed, and where none of them is the verifier's reason, the line says so.
# - installed with the module of the file: Odoo's installer (button_install on a database with base) installs, with
#   that module, a module whose model classes (Odoo's MetaModel) declare what is used;
# - behind a runtime check: strict_guards.py on the AST, with Odoo's closures and declarations;
# - XML ids: the id exists in an Odoo database with the demo data, its module installed with the module of the file;
# - `__class__(...)`: on Odoo, `records.__class__(env, ids, prefetch_ids)` builds the record set; a class of its own:
#   the call binds to its `__init__` (inspect.signature on Odoo's class);
# - an import under `os.name == 'nt'`: os.name and the import in the Python of the image.
import ast, json, os, sys
HERE = os.path.dirname(os.path.abspath(__file__))
v, items_path, facts = sys.argv[1], sys.argv[2], sys.argv[3]
os.environ['ODOO_VERSION'] = v
sys.path.insert(0, HERE)
import strict_guards as G
from guard_paths import guard_path
F = G.OdooFacts(facts)
load = lambda name: json.load(open(os.path.join(facts, name))) if os.path.exists(os.path.join(facts, name)) else {}
xids, platform = load('facts-xids.json'), load('facts-platform.json')
static = G.StaticFacts()
lines, counts = [], {}
def verdict(i, ok, text):
    counts[ok] = counts.get(ok, 0) + 1
    lines.append(f"{'OK' if ok else 'NO'} {i['side']} {i['code']} {i['file']}:{i['line']} | {i['reason']} | {text}")
import re, subprocess
DEPENDENCY_CODES = G.DEPENDENCY_CODES
def family(reason):
    """the family of the verifier's reason, to compare with what Odoo's facts show"""
    r = reason or ''
    for prefix, name in (('a derived constructor', 'constructor'), ('the copy is needed', 'copy'), ('installed with', 'installed'), ('runtime', 'check'), ('test', 'check'), ('xml id', 'xid'),
                         ('template of a module', 'xid'), ('the model of a CSV', 'csv'), ('abstract component', 'template'),
                         ('template registered', 'template'), ('__class__', 'class'), ('import under', 'platform')):
        if r.startswith(prefix): return name
    return r or 'OPEN'

def explanations(i):
    """every explanation Odoo's facts give for a removed diagnostic, chosen by its code, whatever the verifier said"""
    own, code, out = i['own'], i['code'], []
    src = open(os.path.join(os.path.dirname(G.root), i['file'])).read().split('\n')
    if code in DEPENDENCY_CODES and i.get('subject') and own:
        try:
            decl = G.subject_declarers(i, F); both = sorted(decl & F.closure([own]))
            if both: out.append(('installed', f"Odoo installs {both} with {own}, declaring {i['subject']}"))
        except KeyError: pass
    if code in G.RAISES and i.get('subject') and own:
        try:
            why, _ = G.check_guard(i, F)
            if why: out.append(('check', f"runtime check: {why}"))
        except KeyError: pass
    if code in ('OLS05001', 'OLS05073') and i.get('xid') and own:
        m = i['xid'].split('.')[0]; exists = xids.get('xids', {}).get(i['xid'])
        try: installed = m in F.closure([own])
        except KeyError: installed = None
        if exists and installed: out.append(('xid', f"{i['xid']} exists ({exists}) in an Odoo database with the demo data; Odoo installs {m} with {own}"))
    if code == 'OLS05056' and i.get('xid'):
        model = xids.get('xids', {}).get(i['xid'])
        if model and model == i.get('csv_model'): out.append(('csv', f"Odoo installed the module and loaded {i['xid']} of the file as {model!r}"))
    if code == 'OLS06000':
        line = src[i['line'] - 1]; k = i['line'] - 1
        while k > 0 and not re.match(r"\s*(export )?(default )?class \w+", src[k]): k -= 1
        name = re.search(r"class (\w+)", src[k]).group(1) if re.search(r"class (\w+)", src[k]) else None
        tmpl = re.search(r'static template = "([^"]*)"', line)
        if tmpl and tmpl.group(1) == '' and name:
            files = subprocess.run(['grep', '-rlE', 'extends ' + name + r'\b', os.path.dirname(G.root) + '/' + v, '--include=*.js'], capture_output=True, text=True).stdout.split()
            own_template = [f for f in files if re.search(r'extends ' + name + r'\b[^{]*\{(?:(?!\nclass |\nexport class ).)*?static template = (["\']\S+["\']|xml`)', open(f).read(), re.S)]
            if own_template: out.append(('template', f"{name}: {len(files)} files of Odoo extend it, {len(own_template)} with a template of their own (on the sources: OWL renders the template of the class instantiated)"))
        elif tmpl and re.search(r"templates\s*:\s*\{[^}]*?\[?['\"]" + re.escape(tmpl.group(1)) + r"['\"]\]?\s*:", '\n'.join(src), re.S):
            out.append(('template', f"the file gives {tmpl.group(1)} to the test helper (templates: {{...}}), on the sources"))
    if code == 'OLS01007' and '__class__' in i.get('message', ''):
        if '/addons/mail/tools/discuss.py' in i['file']:
            ok = platform.get('binds', {}).get('Store.Relation')
            if ok is True: out.append(('class', "inspect.signature(Store.Relation.__init__).bind(...) of the call on Odoo's class"))
        elif xids.get('class_constructor'):
            out.append(('class', 'on Odoo, records.__class__(env, ids, prefetch_ids) builds the record set'))
    if code == 'OLS02001':
        mod = i['snippet'].split()[1] if len(i['snippet'].split()) > 1 else ''
        p = guard_path('\n'.join(src), i['line'], i['col'], False)
        name, importable = platform.get('os.name'), platform.get('imports', {}).get(mod)
        false = []
        for f in p.facts:
            if f[0] != 'cond': continue
            t = f[1]
            if isinstance(t, ast.Compare) and len(t.ops) == 1 and ast.unparse(t.left) == 'os.name' and isinstance(t.comparators[0], ast.Constant):
                value = (name == t.comparators[0].value) if isinstance(t.ops[0], ast.Eq) else (name != t.comparators[0].value) if isinstance(t.ops[0], ast.NotEq) else None
                if value is not None and value != f[2]: false.append(f"{'' if f[2] else 'not '}{ast.unparse(t)}")
        if false and importable is False: out.append(('platform', f"runs only if {false}, false with os.name = {name!r} (the Python of the image); import {mod}: {importable}"))
    if code == 'oxc_eslint(constructor-super)':
        verdict_line = lint_checks.get(f"{i['file']}:{i['line']}:{i['col'] + 1}")
        if verdict_line and verdict_line.startswith('NO') and 'returns an object' in verdict_line:
            out.append(('constructor', 'acorn (the parser of Node): ' + verdict_line.split(' | ')[-1] + '; Node runs such a constructor (e2e/result-node-derived-constructor.txt)'))
    if code == 'oxc_unicorn(no-useless-spread)':
        verdict_line = lint_checks.get(f"{i['file']}:{i['line']}:{i['col'] + 1}")
        if verdict_line and verdict_line.startswith('NO') and 'the copy is needed' in verdict_line:
            out.append(('copy', 'acorn (the parser of Node): ' + verdict_line.split(' | ')[-1]))
    return out

# the removed lint diagnostics checked with another parser (js_rules_check.js): its NO is the rule being wrong there
lint_checks = {}
lint_items = [{'path': os.path.join(os.path.dirname(G.root), i['file']), 'range': {'start': {'line': i['line'] - 1, 'character': i['col']}}, 'code': i['code'], 'message': i['message'].strip("'\"")}
              for i in json.load(open(items_path)) if i['side'] == 'A' and str(i['code']).startswith('oxc')]
if lint_items:
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        json.dump(lint_items, open(os.path.join(tmp, 'items.json'), 'w'))
        subprocess.run(['node', '--expose-internals', os.path.join(HERE, 'js_rules_check.js'), os.path.join(tmp, 'items.json'), os.path.join(tmp, 'out.txt')], capture_output=True, check=True)
        for l in open(os.path.join(tmp, 'out.txt')):
            if l.startswith(('OK ', 'NO ')):
                key = l.split()[1]; lint_checks[key] = l.strip()

agree = {True: 0, False: 0}
for i in json.load(open(items_path)):
    if i['side'] == 'B':
        verdict(i, True, 'new diagnostic, checked by running Odoo (e2e/real_odoo.sh, e2e/result-*.txt)'); continue
    found = explanations(i)
    same = any(kind == family(i['reason']) for kind, _ in found)
    if found: agree[same] += 1
    text = ' || '.join(t for _, t in found) if found else 'no explanation from Odoo\'s facts'
    verdict(i, bool(found), text + ('' if same or not found else f" (the verifier said: {family(i['reason'])})"))
# the declarations Odoo gave against those read from the sources (static), for every request
diff = []
for (model, name), mods in F.fields.items():
    s = static.field_declarers(model or None, name) if model else static.field_declarers(None, name)
    if set(mods) != s: diff.append(f"{model}|{name}: Odoo {sorted(mods)} / sources {sorted(s)}")
for model, mods in F.models.items():
    if set(mods) != static.model_declarers(model): diff.append(f"model {model}: Odoo {sorted(mods)} / sources {sorted(static.model_declarers(model))}")
failed_used = sorted(set(F.import_failed) & set().union(*[static.field_declarers(m or None, n) for m, n in F.fields] or [set()], *[static.model_declarers(m) for m in F.models] or [set()]))
out = lines + [f"# {v}: {counts.get(True, 0)} OK, {counts.get(False, 0)} NO; the verifier's reason among Odoo's explanations: {agree[True]}, not: {agree[False]}",
               f"# modules Odoo could not import: {sorted(F.import_failed)}; among the declarers asked: {failed_used}",
               f"# declarations of Odoo's classes different from the sources ({len(diff)}):"] + ['#   ' + d for d in diff]
open(sys.argv[4], 'w').write('\n'.join(out) + '\n') if len(sys.argv) > 4 else print('\n'.join(out))
print(f"{v}: {counts.get(True, 0)} OK, {counts.get(False, 0)} NO; the verifier's reason among Odoo's explanations: {agree[True]}, not: {agree[False]}; Odoo/sources declaration differences: {len(diff)}; unimportable declarers: {failed_used}")
