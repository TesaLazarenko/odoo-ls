"""Odoo guards: isinstance(x, BaseModel), 'f' in X._fields, X._name == ...; usage: count2.py <dir>..."""
import ast, os, sys, collections
C = collections.Counter(); EX = collections.defaultdict(list)
BM = {'BaseModel', 'Model', 'AbstractModel', 'TransientModel'}
CHECKED = {'search', 'search_count', 'filtered_domain', 'write', 'create', 'search_read', 'read_group', '_read_group', 'search_fetch', '_search'}

def dotted(e):
    if isinstance(e, ast.Name): return e.id
    if isinstance(e, ast.Attribute):
        d = dotted(e.value); return d + '.' + e.attr if d else None
def tnames(e):
    if isinstance(e, ast.Tuple): return [n for x in e.elts for n in tnames(x)]
    return [(dotted(e) or '?').split('.')[-1]]
def checked_calls(nodes, name):
    n = 0
    for node in nodes:
        for s in ast.walk(node):
            if isinstance(s, ast.Call) and isinstance(s.func, ast.Attribute) and s.func.attr in CHECKED and s.args + s.keywords:
                b = s.func.value
                while isinstance(b, ast.Call) and isinstance(b.func, ast.Attribute): b = b.func.value
                if dotted(b) == name: n += 1
    return n
def strs(nodes):
    return {s.value for node in nodes for s in ast.walk(node) if isinstance(s, ast.Constant) and isinstance(s.value, str)}

for root in sys.argv[1:]:
    for dp, dn, fn in os.walk(root):
        for f in fn:
            if not f.endswith('.py'): continue
            p = os.path.join(dp, f)
            try: tree = ast.parse(open(p, encoding='utf-8').read())
            except Exception: continue
            for func in ast.walk(tree):
                if not isinstance(func, (ast.FunctionDef, ast.AsyncFunctionDef)): continue
                for node in ast.walk(func):
                    if not isinstance(node, (ast.If, ast.Assert)): continue
                    test = node.test
                    neg = isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not)
                    inner = test.operand if neg else test
                    flip = isinstance(inner, ast.Compare) and len(inner.ops) == 1 and isinstance(inner.ops[0], ast.NotIn)
                    holds_in_body = (not neg) != flip
                    if isinstance(node, ast.Assert) and holds_in_body:
                        scope = [s for s in func.body if s.lineno > node.end_lineno]
                    elif isinstance(node, ast.If) and not holds_in_body and node.body and isinstance(node.body[-1], (ast.Return, ast.Raise)):
                        scope = [s for s in ast.walk(func) if isinstance(s, ast.stmt) and s.lineno > node.end_lineno]
                    elif isinstance(node, ast.If) and holds_in_body:
                        scope = node.body
                    else:
                        continue
                    # isinstance(x, BaseModel)
                    if isinstance(inner, ast.Call) and dotted(inner.func) == 'isinstance' and len(inner.args) == 2 and isinstance(inner.args[0], ast.Name):
                        if set(tnames(inner.args[1])) & BM:
                            C['isinstance BaseModel guard'] += 1
                            if checked_calls(scope, inner.args[0].id):
                                C['  + domain/vals call on it'] += 1; EX['bm'].append(f'{p}:{node.lineno}')
                    # 'f' in X._fields
                    if isinstance(inner, ast.Compare) and len(inner.ops) == 1 and isinstance(inner.comparators[0], ast.Attribute) and inner.comparators[0].attr == '_fields' and isinstance(inner.left, ast.Constant):
                        if True:
                            C["'f' in X._fields guard"] += 1
                            base = dotted(inner.comparators[0].value)
                            if base and checked_calls(scope, base) and inner.left.value in strs(scope):
                                C["  + domain/vals call on X naming f"] += 1; EX['fields'].append(f'{p}:{node.lineno}')
                    # X._name == 'm'
                    if isinstance(inner, ast.Compare) and len(inner.ops) == 1 and isinstance(inner.left, ast.Attribute) and inner.left.attr == '_name' and isinstance(inner.ops[0], (ast.Eq, ast.In)) and not neg and isinstance(node, ast.If):
                        C['X._name == guard'] += 1
                        base = dotted(inner.left.value)
                        if base and checked_calls(scope, base):
                            C['  + domain/vals call on X'] += 1; EX['name'].append(f'{p}:{node.lineno}')
for k, v in C.items(): print(f'{v:6d} {k}')
for k, v in EX.items():
    print(k, len(v))
    for x in v[:12]: print('   ', x.split('.odoo-src/')[-1])
