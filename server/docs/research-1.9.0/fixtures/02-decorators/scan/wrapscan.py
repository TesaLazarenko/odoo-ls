"""Decorators whose wrapper keeps f's signature for the server (functools.wraps or (*args, **kwargs))
but calls f with other leading positional arguments (injects or drops)."""
import ast, os, sys, collections
root = sys.argv[1]
def is_wraps(d):
    e = d.func if isinstance(d, ast.Call) else d
    return (isinstance(e, ast.Name) and e.id == 'wraps') or (isinstance(e, ast.Attribute) and e.attr == 'wraps')
def pos_names(args):
    return [a.arg for a in args.posonlyargs + args.args]
found = []
decouses = collections.Counter()
for dp, dn, fns in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git')]
    for fn in fns:
        if not fn.endswith('.py'): continue
        p = os.path.join(dp, fn)
        try: tree = ast.parse(open(p, 'rb').read())
        except Exception: continue
        for node in ast.walk(tree):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                for d in node.decorator_list:
                    e = d.func if isinstance(d, ast.Call) else d
                    n = e.attr if isinstance(e, ast.Attribute) else getattr(e, 'id', None)
                    if n: decouses[n] += 1
            if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) or not node.args.args: continue
            fparam = (node.args.posonlyargs + node.args.args)[0].arg
            returned = {r.value.id for r in ast.walk(node) if isinstance(r, ast.Return) and isinstance(r.value, ast.Name)}
            for w in node.body:
                if not isinstance(w, (ast.FunctionDef, ast.AsyncFunctionDef)) or w.name not in returned: continue
                wraps = any(is_wraps(d) for d in w.decorator_list)
                lw = pos_names(w.args)
                passthrough = not lw and w.args.vararg is not None
                if not (wraps or passthrough): continue
                for c in ast.walk(w):
                    if isinstance(c, ast.Call) and isinstance(c.func, ast.Name) and c.func.id == fparam:
                        ca = []
                        for a in c.args:
                            if isinstance(a, ast.Starred): break
                            ca.append(ast.unparse(a))
                        has_star = any(isinstance(a, ast.Starred) for a in c.args)
                        if ca != lw or (w.args.vararg and not has_star):
                            kind = 'inject' if len(ca) > len(lw) else 'drop' if len(ca) < len(lw) else 'other'
                            found.append((p, node.lineno, node.name, kind, lw, ca, wraps))
                        break
for f in found:
    print(f[3], f[0].replace(root, ''), f[1], f[2], 'wrapper', f[4], 'calls f with', f[5], 'wraps' if f[6] else '(*args)', 'uses', decouses[f[2]])
print('TOTAL', len(found), 'decorated defs', sum(decouses[f[2]] for f in found))
