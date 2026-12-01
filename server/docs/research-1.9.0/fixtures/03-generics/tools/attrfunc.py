import ast, os, sys
root = sys.argv[1]; n = 0; files = []
for dp, dn, fn in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git', 'static')]
    for f in fn:
        if not f.endswith('.py'): continue
        p = os.path.join(dp, f)
        try: t = ast.parse(open(p, encoding='utf-8').read())
        except Exception: continue
        funcs = {x.name for x in t.body if isinstance(x, (ast.FunctionDef, ast.AsyncFunctionDef))}
        def isfunc(v):
            if isinstance(v, ast.Lambda): return True
            if isinstance(v, ast.Name) and v.id in funcs: return True
            if isinstance(v, ast.IfExp): return isfunc(v.body) or isfunc(v.orelse)
            return False
        for x in ast.walk(t):
            if isinstance(x, ast.Assign) and any(isinstance(tg, ast.Attribute) and isinstance(tg.value, ast.Name) and tg.value.id == 'self' for tg in x.targets) and isfunc(x.value):
                n += 1; files.append(f'{p.split(root)[-1]}:{x.lineno}')
print(n); print('\n'.join(files[:15]))
