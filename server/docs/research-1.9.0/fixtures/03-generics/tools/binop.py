import ast, os, sys, collections
root = sys.argv[1]; C = collections.Counter()
def recish(e):
    if isinstance(e, ast.Name): return e.id in ('self', 'records', 'recs') or e.id.endswith('_ids')
    if isinstance(e, ast.Attribute): return e.attr.endswith('_ids')
    if isinstance(e, ast.Call) and isinstance(e.func, ast.Attribute):
        return e.func.attr in ('filtered', 'sorted', 'search', 'browse', 'mapped', 'sudo', 'with_context', 'exists', 'filtered_domain', 'with_company')
    if isinstance(e, ast.Subscript) and isinstance(e.value, ast.Attribute) and e.value.attr == 'env': return True
    return False
for dp, dn, fn in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git', 'static')]
    for f in fn:
        if not f.endswith('.py'): continue
        try: t = ast.parse(open(os.path.join(dp, f), encoding='utf-8').read())
        except Exception: continue
        for n in ast.walk(t):
            if isinstance(n, ast.BinOp) and isinstance(n.op, (ast.BitOr, ast.Add, ast.BitAnd, ast.Sub)) and recish(n.left) and recish(n.right):
                C[type(n.op).__name__] += 1
            if isinstance(n, ast.Assign) and isinstance(n.value, ast.BoolOp) and isinstance(n.value.op, ast.Or) and all(recish(v) or (isinstance(v, ast.Attribute) and v.attr.endswith('_id')) for v in n.value.values):
                C['assign_or_both_records'] += 1
print(dict(C))
