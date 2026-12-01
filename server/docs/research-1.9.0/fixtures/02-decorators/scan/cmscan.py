import ast, os, sys, collections
root = sys.argv[1]
c = collections.Counter(); names = set()
for dp, dn, fns in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git')]
    for fn in fns:
        if not fn.endswith('.py'): continue
        p = os.path.join(dp, fn)
        try: tree = ast.parse(open(p, 'rb').read())
        except Exception: continue
        for n in ast.walk(tree):
            if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)):
                for d in n.decorator_list:
                    e = d.func if isinstance(d, ast.Call) else d
                    nm = e.attr if isinstance(e, ast.Attribute) else getattr(e, 'id', '')
                    if nm in ('contextmanager', 'asynccontextmanager'):
                        yields = [y for y in ast.walk(n) if isinstance(y, ast.Yield)]
                        yv = any(y.value is not None and not (isinstance(y.value, ast.Constant) and y.value.value is None) for y in yields)
                        c[(nm, 'annotated' if n.returns else 'plain', 'yields value' if yv else 'yields nothing')] += 1
                        if yv: names.add(n.name)
        # with f() as x where f is a known contextmanager name (approximate, same tree)
        for n in ast.walk(tree):
            if isinstance(n, (ast.With, ast.AsyncWith)):
                for it in n.items:
                    e = it.context_expr
                    if isinstance(e, ast.Call) and it.optional_vars is not None:
                        f = e.func
                        nm = f.attr if isinstance(f, ast.Attribute) else getattr(f, 'id', '')
                        c[('with-as-candidate', nm)] += 1
tot = sum(v for k, v in c.items() if k[0] == 'with-as-candidate' and k[1] in names)
for k, v in sorted(c.items(), key=str):
    if k[0] != 'with-as-candidate': print(k, v)
print('with ... as x using a contextmanager yielding a value (by name):', tot)
