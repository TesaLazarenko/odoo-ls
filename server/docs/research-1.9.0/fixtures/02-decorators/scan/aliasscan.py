"""Functions returning a local alias of one of their parameters (`g = func; return g`), split by
whether that parameter is annotated."""
import ast, os, sys, collections
root = sys.argv[1]; c = collections.Counter()
for dp, dn, fns in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git')]
    for f in fns:
        if not f.endswith('.py'): continue
        try: tree = ast.parse(open(os.path.join(dp, f), 'rb').read())
        except Exception: continue
        for n in ast.walk(tree):
            if not isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)): continue
            params = {a.arg: a for a in n.args.posonlyargs + n.args.args}
            alias = {}
            for s in n.body:
                if isinstance(s, ast.Assign) and len(s.targets) == 1 and isinstance(s.targets[0], ast.Name) and isinstance(s.value, ast.Name) and s.value.id in params:
                    alias[s.targets[0].id] = s.value.id
            for r in ast.walk(n):
                if isinstance(r, ast.Return) and isinstance(r.value, ast.Name) and r.value.id in alias:
                    c['annotated' if params[alias[r.value.id]].annotation else 'plain'] += 1
                    break
print(root.rstrip('/').split('/')[-1], dict(c))
