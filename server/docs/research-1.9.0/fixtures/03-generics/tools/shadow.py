import ast, os, sys, json, collections
root = sys.argv[1]; diagf = sys.argv[2] if len(sys.argv) > 2 else None
hits = []  # (path, line_start, line_end, name)
def bound_names(scope_node):
    # names assigned in a function scope (not inside nested comps/lambdas/defs)
    names = {}
    def walk(n):
        for c in ast.iter_child_nodes(n):
            if isinstance(c, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef, ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)):
                continue
            if isinstance(c, ast.Name) and isinstance(c.ctx, ast.Store):
                names.setdefault(c.id, c.lineno)
            if isinstance(c, ast.arg):
                names.setdefault(c.arg, c.lineno)
            walk(c)
    if isinstance(scope_node, (ast.FunctionDef, ast.AsyncFunctionDef)):
        for a in scope_node.args.args + scope_node.args.kwonlyargs + scope_node.args.posonlyargs:
            names.setdefault(a.arg, scope_node.lineno)
    walk(scope_node)
    return names
for dp, dn, fn in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git', 'static')]
    for f in fn:
        if not f.endswith('.py'): continue
        p = os.path.join(dp, f)
        try: t = ast.parse(open(p, encoding='utf-8').read())
        except Exception: continue
        for scope in ast.walk(t):
            if not isinstance(scope, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Module)): continue
            names = bound_names(scope)
            def comps(n):
                for c in ast.iter_child_nodes(n):
                    if isinstance(c, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)): continue
                    if isinstance(c, (ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)):
                        for g in c.generators:
                            for tn in ast.walk(g.target):
                                if isinstance(tn, ast.Name) and tn.id in names and tn.id != '_':
                                    hits.append((p, c.lineno, c.end_lineno, tn.id))
                    comps(c)
            comps(scope)
print('shadowing comprehension vars:', len(hits), 'files:', len({h[0] for h in hits}))
if diagf:
    last = {}
    for e in json.load(open(diagf))['events']:
        if e.get('type') == 'diagnostic': last[e['uri'].replace('file://', '')] = e['diagnostics']
    n = 0
    for p, a, b, name in hits:
        for d in last.get(p, []):
            l = d['range']['start']['line'] + 1
            if a <= l <= b:
                n += 1; print('  DIAG', p.split('.odoo-src/')[-1], l, d.get('code'), d['message'][:100], '| var', name)
    print('diagnostics inside shadowing comprehensions:', n)
