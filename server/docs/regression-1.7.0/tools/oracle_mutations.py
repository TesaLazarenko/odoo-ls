# oracle_mutations.py <version> <items.json> <facts dir>: whether the checks of odoo_confirm.py tell a true explanation from
# a false one. Each removed diagnostic that Odoo's facts explain is changed in what the explanation rests on, and the
# check must not explain it any more:
# - installed with the module of the file: the subject (model, field, member) renamed to one nothing declares;
# - behind a runtime check: in the text of the file, the strings proving the module renamed to a module that does not
#   exist; and, separately, the `if` of the check negated (`if not (...)`, a one-line condition);
# - an XML id: renamed to one that does not exist in the Odoo database.
# Prints, for each kind, how many were changed and how many the checks still explained (each such line listed: 0
# expected).
import ast, copy, json, os, re, sys
HERE = os.path.dirname(os.path.abspath(__file__))
v, items_path, facts = sys.argv[1], sys.argv[2], sys.argv[3]
os.environ['ODOO_VERSION'] = v
sys.path.insert(0, HERE)
import strict_guards as G
F = G.OdooFacts(facts)
xids = json.load(open(os.path.join(facts, 'facts-xids.json')))['xids']
results = {}
def record(kind, item, still, detail=''):
    r = results.setdefault(kind, [0, []]); r[0] += 1
    if still: r[1].append(f"{item['code']} {item['file']}:{item['line']} {detail}")
for i in json.load(open(items_path)):
    if i['side'] != 'A' or not i['own']: continue
    code = i['code']
    src_path = os.path.join(os.path.dirname(G.root), i['file'])
    # installed with the module: a subject nothing declares
    if code in G.DEPENDENCY_CODES and i.get('subject'):
        try:
            if G.subject_declarers(i, F) & F.closure([i['own']]):
                m = dict(i, subject='zz_mutated_subject_nobody_declares', model=i.get('model'))
                record('installed: subject renamed', i, bool(G.subject_declarers(m, F) & F.closure([i['own']])))
        except KeyError: pass
    # a runtime check: the proving strings renamed, then the check negated; when the code has several checks, each
    # proving it alone (`ensure_installed('a')`, `ensure_installed('b')`), each one found is changed in turn, until no
    # explanation is left (at most 6 rounds): the count is of the proofs removed
    if code in G.RAISES and i.get('subject'):
        try: why, path = G.check_guard(i, F)
        except KeyError: why = None
        if why:
            def rename(text, why):
                fact = why.split(' <- ')[0]
                strings = [x for x in re.findall(r"'([^']+)'", fact) if x not in ('module', 'model', 'field', 'xid', 'never')]
                for x in strings:
                    names = {x} | ({x.split('.')[0]} if '.' in x and fact.startswith("('xid'") else set())
                    for name in names:
                        text = re.sub(r"(['\"])(base\.module_)?" + re.escape(name) + r"(\.[\w.]+)?\1", lambda m: m.group(1) + (m.group(2) or '') + 'zz_no_such_' + name.replace('.', '_') + (m.group(3) or '') + m.group(1), text)
                return text
            def negate(text, why, path):
                proof = why.split(' <- ', 1)[1]
                proof = proof[4:] if proof.startswith('not ') else proof
                proof = proof.split(': ')[0].removeprefix('if ').strip() if proof.startswith('if ') else proof
                candidates = [f for f in path.facts if f[0] in ('cond', 'installs') and f[1].lineno == getattr(f[1], 'end_lineno', -1) and proof.startswith(ast.unparse(f[1]).strip()[:60])]
                if not candidates: return text
                f = max(candidates, key=lambda f: len(ast.unparse(f[1])))
                lines = text.split('\n'); k = f[1].lineno - 1; t0, t1 = f[1].col_offset, f[1].end_col_offset
                line = lines[k]
                if not (line.lstrip().startswith(('if ', 'elif ', 'while ')) and line.rstrip().endswith(':') and t1 <= len(line)): return text
                lines[k] = line[:t0] + 'not (' + line[t0:t1] + ')' + line[t1:]
                return '\n'.join(lines)
            for kind, change in (('runtime check: proving strings renamed', rename), ('runtime check: its if negated', negate)):
                text, current, current_path, rounds = open(src_path).read(), why, path, 0
                while current and rounds < 6:
                    changed = change(text, current) if change is rename else change(text, current, current_path)
                    if changed == text: break
                    text, rounds = changed, rounds + 1
                    try: current, current_path = G.check_guard(i, F, source=text)
                    except KeyError: current = None
                if rounds:
                    record(kind, i, bool(current), f"{current} (after {rounds} change(s))")
                    results[kind].append(rounds) if False else None
                    results.setdefault(kind + ' rounds', [0, []])
                    results[kind + ' rounds'][0] += rounds
    # an XML id that does not exist
    if code in ('OLS05001', 'OLS05073') and i.get('xid') and xids.get(i['xid']):
        record('xml id renamed', i, bool(xids.get(i['xid'] + '_zz_mutated')))
for kind, (n, still) in results.items():
    if kind.endswith(' rounds'): continue
    rounds = results.get(kind + ' rounds', [0])[0]
    print(f"{v} {kind}: {n} changed{f' ({rounds} proofs removed)' if rounds else ''}, still explained {len(still)}")
    for line in still: print('   ', line)
