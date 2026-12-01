import ast, os, sys
root = sys.argv[1]; gens = 0; withval = 0; annotated = 0
class V(ast.NodeVisitor):
    pass
def own_nodes(fn):
    # nodes of fn, not of nested functions/lambdas/classes
    stack = list(fn.body)
    while stack:
        n = stack.pop()
        yield n
        for ch in ast.iter_child_nodes(n):
            if not isinstance(ch, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)):
                stack.append(ch)
for dp, dn, fns in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git')]
    for f in fns:
        if not f.endswith('.py'): continue
        try: tree = ast.parse(open(os.path.join(dp, f), 'rb').read())
        except Exception: continue
        for n in ast.walk(tree):
            if isinstance(n, ast.FunctionDef):
                nodes = list(own_nodes(n))
                if any(isinstance(x, (ast.Yield, ast.YieldFrom)) for x in nodes):
                    gens += 1
                    if n.returns: annotated += 1
                    if any(isinstance(x, ast.Return) and x.value is not None and not (isinstance(x.value, ast.Constant) and x.value.value is None) for x in nodes):
                        withval += 1
print(root.split('/')[-1] or root, 'generators', gens, 'annotated', annotated, 'with return <value>', withval)
