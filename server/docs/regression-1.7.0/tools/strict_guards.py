# strict_guards.py <version> <items.json> [odoo facts.json]: every removed diagnostic the verifier put behind a runtime
# check, checked again from the AST of the file (guard_paths.py), with the polarity of each condition (`not`, `!=`,
# `not in`, `else`, `skipIf`, an `if` that stops) and only the forms whose meaning in Odoo is known; what a module, a
# model or a field being there implies comes from Odoo itself when facts.json is given (odoo_facts.py: its installer and
# its registry), else from the manifests and the model classes of the sources.
import ast, json, os, sys, collections
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from guard_paths import guard_path

v, items_path = (sys.argv[1], sys.argv[2]) if __name__ == '__main__' else (os.environ['ODOO_VERSION'], None)
root = os.path.join(os.path.expanduser(os.environ.get('ODOO_SRC_ROOT', '~/odoo_linter/.odoo-src')), v); major = int(v.split('.')[0])
INSTALLED_STATES = {'installed', 'to upgrade'}
MODULE_STATES = {'installed', 'to upgrade', 'uninstalled', 'to install', 'to remove', 'uninstallable'}

class StaticFacts:
    """from the sources: the manifests (closure as Odoo's installer) and the model classes"""
    def __init__(self):
        self.mans, self.paths = {}, {}
        for base in (root + '/odoo/addons', root + '/addons'):
            for n in sorted(os.listdir(base)):
                p = f'{base}/{n}/__manifest__.py'
                if n not in self.mans and os.path.isfile(p):
                    try: self.mans[n] = ast.literal_eval(open(p).read()); self.paths[n] = f'{base}/{n}'
                    except Exception: pass
        self.models, self.fields, self.members = collections.defaultdict(set), collections.defaultdict(set), collections.defaultdict(set)
        for n, p in self.paths.items():
            for dp, _, fs in os.walk(p):
                if '/tests' in dp[len(p):] or '/static' in dp[len(p):]: continue
                for f in fs:
                    if not f.endswith('.py'): continue
                    try: tree = ast.parse(open(os.path.join(dp, f), errors='ignore').read())
                    except SyntaxError: continue
                    for c in ast.walk(tree):
                        if not isinstance(c, ast.ClassDef): continue
                        names, inherit = [], []
                        for s in c.body:
                            if isinstance(s, ast.Assign) and len(s.targets) == 1 and isinstance(s.targets[0], ast.Name):
                                t = s.targets[0].id
                                vals = [x.value for x in ast.walk(s.value) if isinstance(x, ast.Constant) and isinstance(x.value, str)]
                                if t == '_name': names += vals[:1]
                                elif t == '_inherit': inherit += vals
                        model_names = names or inherit
                        if not model_names: continue
                        for m in names: self.models[m].add(n)
                        for s in c.body:
                            if isinstance(s, ast.Assign) and len(s.targets) == 1 and isinstance(s.targets[0], ast.Name):
                                val = s.value
                                if isinstance(val, ast.Call) and isinstance(val.func, ast.Attribute) and isinstance(val.func.value, ast.Name) and val.func.value.id == 'fields':
                                    for m in model_names: self.fields[(m, s.targets[0].id)].add(n)
                                    self.members[s.targets[0].id].add(n)
                            elif isinstance(s, (ast.FunctionDef, ast.AsyncFunctionDef)):
                                for m in model_names: self.fields[(m, s.name)].add(n)
                                self.members[s.name].add(n)
        self._cl = {}
    def is_module(self, m): return m in self.mans
    def closure(self, roots):
        key = tuple(sorted(set(roots)))
        if key in self._cl: return self._cl[key]
        c = set(); q = list(key) + ['base']
        while True:
            while q:
                n = q.pop()
                if n in c or n not in self.mans: continue
                c.add(n); q.extend(self.mans[n].get('depends', []))
            added = False
            for n, m in self.mans.items():
                if n in c: continue
                ai = m.get('auto_install', False)
                if not ai or (major >= 18 and m.get('countries')): continue
                trig = m.get('depends', []) if ai is True else ai
                if all(t in c for t in trig): q.append(n); added = True
            if not added: break
        self._cl[key] = c; return c
    def model_declarers(self, model): return self.models.get(model, set())
    def field_declarers(self, model, name):
        if model: return self.fields.get((model, name), set())
        return self.members.get(name, set())

class OdooFacts(StaticFacts):
    """the closures computed by Odoo's installer and the declarations of Odoo's model classes (odoo_facts.sh: a folder
    with facts-classes.json and facts-closures.json)"""
    def __init__(self, path):
        d = json.load(open(os.path.join(path, 'facts-classes.json')))
        self.import_failed = d['import_failed']
        self.mans = {m: None for m in d['modules']}
        self.cl = {k: set(v) for k, v in json.load(open(os.path.join(path, 'facts-closures.json')))['closures'].items()}
        self.models = collections.defaultdict(set, {k: set(v) for k, v in d['models'].items()})
        self.fields = collections.defaultdict(set, {tuple(k.split('|')): set(v) for k, v in d['fields'].items()})
        self.members = collections.defaultdict(set, {k: set(v) for k, v in d['members'].items()})
    def closure(self, roots):
        key = ','.join(sorted(set(roots)))
        if key not in self.cl: raise KeyError(f'no closure from Odoo for {key}')
        return self.cl[key]

def strings(e, assigned, seen=None):
    out = []
    seen = seen or set()
    for x in ast.walk(e):
        if isinstance(x, ast.Constant) and isinstance(x.value, str): out.append(x.value)
        elif isinstance(x, ast.Name) and x.id in assigned and x.id not in seen:
            seen.add(x.id); out += strings(assigned[x.id], assigned, seen)
    return out

def resolve(e, assigned):
    while isinstance(e, ast.Name) and e.id in assigned: e = assigned[e.id]
    return e

def env_model(e, assigned):
    """`env['model']` (self.env, cls.env, env, record.env): the model"""
    e = resolve(e, assigned)
    if isinstance(e, ast.Subscript) and is_env(e.value) and isinstance(e.slice, ast.Constant): return e.slice.value
    return None

def is_env(e):
    return (isinstance(e, ast.Attribute) and e.attr == 'env') or (isinstance(e, ast.Name) and e.id == 'env')

def module_record(e, assigned):
    """`env['ir.module.module']._get('m')`, `env['ir.module.module'].search([('name', '=', 'm')...])`, `env.ref('base.module_m')`: m"""
    e = resolve(e, assigned)
    if isinstance(e, ast.Call) and isinstance(e.func, ast.Attribute):
        if e.func.attr in ('_get', 'search') and env_model(e.func.value, assigned) == 'ir.module.module':
            s = [x for a in e.args for x in strings(a, assigned) if x not in ('name', '=', 'state') and x not in MODULE_STATES]
            return s[0] if s else None
        if e.func.attr == 'ref' and e.args and isinstance(e.args[0], ast.Constant) and str(e.args[0].value).startswith('base.module_'):
            return e.args[0].value[len('base.module_'):]
    return None

def facts_of(e, pol, assigned):
    """what exists when `e` is `pol` (True: the condition holds; False: it does not): a set of
    ('module', m) | ('model', m) | ('field', model or None, name) | ('xid', id); only the forms whose meaning in Odoo is known"""
    e = resolve(e, assigned) if isinstance(e, ast.Name) else e
    if isinstance(e, ast.NamedExpr): return facts_of(e.value, pol, assigned)
    if isinstance(e, ast.UnaryOp) and isinstance(e.op, ast.Not): return facts_of(e.operand, not pol, assigned)
    if isinstance(e, ast.BoolOp):
        parts = [facts_of(x, pol, assigned) for x in e.values]
        if isinstance(e.op, ast.And) == pol: return set().union(*parts)       # all of them hold
        return set.intersection(*parts) if parts else set()                   # one of them holds
    if isinstance(e, ast.Compare) and len(e.ops) == 1:
        op, left, right = e.ops[0], e.left, e.comparators[0]
        if isinstance(op, (ast.In, ast.NotIn)):
            p = pol if isinstance(op, ast.In) else not pol
            if not p or not (isinstance(left, ast.Constant) and isinstance(left.value, str)):
                # `module.state in ['installed', 'to upgrade']`
                if isinstance(left, ast.Attribute) and left.attr == 'state':
                    m = module_record(left.value, assigned)
                    states = set(strings(right, assigned))
                    if m and states and (states <= INSTALLED_STATES) == p and (states <= INSTALLED_STATES or not (states & INSTALLED_STATES)):
                        return {('module', m)}
                return set()
            s = left.value; r = resolve(right, assigned)
            if is_env(r): return {('model', s)}
            if isinstance(r, ast.Call) and isinstance(r.func, ast.Attribute) and r.func.attr == '_installed': return {('module', s)}
            if isinstance(r, ast.Attribute) and r.attr in ('_init_modules',): return {('module', s)}
            if isinstance(r, ast.Attribute) and r.attr == '_fields': return {('field', env_model(r.value, assigned), s)}
            if env_model(r, assigned): return {('field', env_model(r, assigned), s)}
            if isinstance(r, (ast.Name, ast.Attribute)) and not isinstance(r, ast.Constant): return {('field', None, s)}   # `'f' in record`
            return set()
        if isinstance(op, (ast.Eq, ast.NotEq, ast.Is, ast.IsNot)):
            p = pol if isinstance(op, (ast.Eq, ast.Is)) else not pol
            for a, b in ((left, right), (right, left)):
                if isinstance(a, ast.Attribute) and a.attr == 'state' and isinstance(b, ast.Constant) and b.value in MODULE_STATES:
                    m = module_record(a.value, assigned)
                    if m and (b.value in INSTALLED_STATES) == p: return {('module', m)}
            return set()
        if isinstance(op, (ast.Gt, ast.GtE)) and pol: return facts_of(left, True, assigned)
        return set()
    if isinstance(e, ast.Call) and pol:
        f = e.func
        if isinstance(f, ast.Name) and f.id == 'hasattr' and len(e.args) == 2 and isinstance(e.args[1], ast.Constant):
            return {('field', env_model(e.args[0], assigned), e.args[1].value)}
        if isinstance(f, ast.Attribute):
            if f.attr == 'ref' and e.args and isinstance(e.args[0], ast.Constant) and any(k.arg == 'raise_if_not_found' for k in e.keywords):
                return {('xid', e.args[0].value)}
            if f.attr == 'get' and isinstance(f.value, ast.Attribute) and f.value.attr == '_fields' and e.args and isinstance(e.args[0], ast.Constant):
                return {('field', env_model(f.value.value, assigned), e.args[0].value)}
            if f.attr in ('search', 'search_count') and env_model(f.value, assigned) == 'ir.module.module':
                ss = strings(e, assigned)
                if 'state' in ss and set(ss) & INSTALLED_STATES and not set(ss) & (MODULE_STATES - INSTALLED_STATES):
                    m = module_record(e, assigned)
                    if m: return {('module', m)}
        return set()
    if pol and module_record(e, assigned) and isinstance(resolve(e, assigned), ast.Call) and 'state' in strings(resolve(e, assigned), assigned):
        return facts_of(resolve(e, assigned), pol, assigned)
    return set()

# the codes of a use outside the dependencies, which a dependency installed with the module explains
DEPENDENCY_CODES = ('OLS03001', 'OLS03003', 'OLS03011', 'OLS03014', 'OLS03019', 'OLS03028', 'OLS05078', 'OLS06001')
RAISES = {'OLS03001': 'KeyError', 'OLS05078': 'ValueError', 'OLS05001': 'ValueError', 'OLS03014': 'ValueError',
          'OLS03028': 'AttributeError', 'OLS03011': 'AttributeError', 'OLS03019': 'AttributeError', 'OLS03003': 'ImportError'}
BASES = {'KeyError': {'KeyError', 'LookupError'}, 'ValueError': {'ValueError'}, 'AttributeError': {'AttributeError'},
         'ImportError': {'ImportError', 'ModuleNotFoundError'}}
def catches(handlers, exc):
    for h in handlers:
        if h.type is None: return True
        names = [x.attr if isinstance(x, ast.Attribute) else getattr(x, 'id', '') for x in (h.type.elts if isinstance(h.type, ast.Tuple) else [h.type])]
        if any(n in ('Exception', 'BaseException') or n in BASES.get(exc, {exc}) for n in names): return True
    return False

def raising_facts(stmts, handlers, assigned):
    """a try body that fails without a module, its except catching that failure: what exists after it"""
    out = set()
    for s in stmts:
        for x in ast.walk(s):
            if isinstance(x, ast.Call) and isinstance(x.func, ast.Attribute) and x.func.attr == 'ref' and x.args and isinstance(x.args[0], ast.Constant) \
                    and not any(k.arg == 'raise_if_not_found' for k in x.keywords) and catches(handlers, 'ValueError'):
                out.add(('xid', x.args[0].value))
            if isinstance(x, ast.Subscript) and is_env(x.value) and isinstance(x.slice, ast.Constant) and catches(handlers, 'KeyError'):
                out.add(('model', x.slice.value))
            if isinstance(x, ast.ImportFrom) and (x.module or '').startswith('odoo.addons.') and catches(handlers, 'ImportError'):
                out.add(('module', x.module.split('.')[2]))
    return out

def subject_declarers(i, F):
    code, s = i['code'], i['subject']
    if code == 'OLS03001': return F.model_declarers(s)
    if code in ('OLS03003', 'OLS06001'): return {s}
    if code == 'OLS05078': return {s.split('.')[0]}
    return F.field_declarers(i.get('model'), s) or F.field_declarers(None, s)

def available(i, F, extra):
    """the subject of the item is there when the module of the file and `extra` are installed"""
    decl = subject_declarers(i, F)
    return bool(decl & F.closure([i['own']] + list(extra)))

def proves(fact, i, F):
    kind = fact[0]
    if kind == 'never': return True
    if kind == 'module': return F.is_module(fact[1]) and available(i, F, [fact[1]])
    if kind == 'xid':
        m = fact[1].split('.')[0]
        return F.is_module(m) and available(i, F, [m])
    if kind == 'model':
        if i['code'] == 'OLS03001' and fact[1] == i['subject']: return True
        d = F.model_declarers(fact[1])
        answers = [available(i, F, [m]) for m in sorted(d)]
        return bool(d) and all(answers)
    if kind == 'field':
        model, name = fact[1], fact[2]
        if name == i['subject'] and (model is None or i.get('model') in (None, model)): return True
        d = F.field_declarers(model, name) if model else F.field_declarers(None, name)
        answers = [available(i, F, [m]) for m in sorted(d)]
        return bool(d) and all(answers)
    return False

# with REQUESTS_OUT every candidate is evaluated, so that Odoo is asked whatever its answers change
EXHAUSTIVE = bool(os.environ.get('REQUESTS_OUT'))

def check_guard(i, F, source=None):
    """why the line of item `i` only runs with what it uses there (None: not shown), and the conditions on its path;
    `source`: the text of the file instead of the file (oracle_mutations.py)"""
    tests = '/tests/' in i['file']
    p = guard_path(source if source is not None else open(os.path.join(os.path.dirname(root), i['file'])).read(), i['line'], i['col'], tests)
    why = None
    for f in p.facts:
        cand = []
        if f[0] == 'cond': cand = [(fact, f"{'' if f[2] else 'not '}{ast.unparse(f[1])[:90]}") for fact in facts_of(f[1], f[2], p.assigned)]
        elif f[0] == 'ensure': cand = [(('module', f[1]), f"ensure_installed('{f[1]}')")]
        elif f[0] == 'never': cand = [(('never',), f[1])]
        elif f[0] == 'try' and tests and catches(f[1], RAISES.get(i['code'], '?')): cand = [(('never',), f"inside a try catching {RAISES.get(i['code'])}")]
        elif f[0] == 'installs':
            m = module_record(f[2], p.assigned)
            if m and ('module', m) in facts_of(f[1], False, p.assigned): cand = [(('module', m), f"if {ast.unparse(f[1])[:60]}: {m}.button_immediate_install()")]
        elif f[0] == 'trycheck': cand = [(fact, f"try ... except: skipTest ({fact})") for fact in raising_facts(f[1], f[2], p.assigned)]
        for fact, text in cand:
            if proves(fact, i, F) and not why: why = f"{fact} <- {text}"
            if why and not EXHAUSTIVE: break
        if why and not EXHAUSTIVE: break
    return why, p


if __name__ == '__main__':
    F = OdooFacts(sys.argv[3]) if len(sys.argv) > 3 else StaticFacts()
    # REQUESTS_OUT: what Odoo must answer for this run (odoo_facts.py): the closures, the declarations, the XML ids
    REQ = {'closures': set(), 'models': set(), 'members': set(), 'xids': set(), 'union': set()}
    if os.environ.get('REQUESTS_OUT') and not isinstance(F, OdooFacts):
        _closure, _models, _fields = F.closure, F.model_declarers, F.field_declarers
        def closure_logged(roots): REQ['closures'].add(tuple(sorted(set(roots)))); return _closure(roots)
        def models_logged(model): REQ['models'].add(model); d = _models(model); REQ['union'].update(d); return d
        def fields_logged(model, name): REQ['members'].add((model or '', name)); d = _fields(model, name); REQ['union'].update(d); return d
        F.closure, F.model_declarers, F.field_declarers = closure_logged, models_logged, fields_logged
    result = collections.Counter(); lines = []
    for i in json.load(open(items_path)):
        r = i['reason'] or ''
        if not (r.startswith('runtime') or r.startswith('test')): continue
        why, p = check_guard(i, F)
        result['confirmed' if why else 'NOT CONFIRMED'] += 1
        lines.append(f"{'OK ' if why else 'NO '} {i['code']} {i['file']}:{i['line']} | {i['reason']} | {why or [(f[0], ast.unparse(f[1])[:80] if f[0] == 'cond' else f[1:]) for f in p.facts if f[0] != 'trycheck']}")
    print('\n'.join(lines))
    print(v, dict(result))
    if os.environ.get('REQUESTS_OUT') and not isinstance(F, OdooFacts):
        # the other removed diagnostics: installed with the module of the file, XML ids
        for i in json.load(open(items_path)):
            if i['side'] != 'A' or not i['reason']: continue
            if i.get('installed'): REQ['union'].add(i['installed'])
            if i.get('subject') and i['own'] and i['code'] in DEPENDENCY_CODES:
                F.closure([i['own']]); subject_declarers(i, F)
                if i['code'] in RAISES: check_guard(i, F)
            if i.get('xid'):
                F.closure([i['own']]); REQ['xids'].add(i['xid']); REQ['union'].add(i['xid'].split('.')[0])
        json.dump({k: sorted(list(x) if isinstance(x, tuple) else x for x in vals) for k, vals in REQ.items()}, open(os.environ['REQUESTS_OUT'], 'w'), indent=0)
