"""If-bodies ending with a call that never returns (by name), usage: count3.py <dir>..."""
import ast, os, sys, collections, re
C = collections.Counter()
for root in sys.argv[1:]:
    for dp, dn, fn in os.walk(root):
        for f in fn:
            if not f.endswith('.py'): continue
            try: tree = ast.parse(open(os.path.join(dp, f), encoding='utf-8').read())
            except Exception: continue
            for node in ast.walk(tree):
                for body in ([node.body, node.orelse] if isinstance(node, ast.If) else []):
                    if body and isinstance(body[-1], ast.Expr) and isinstance(body[-1].value, ast.Call):
                        fn_ = body[-1].value.func
                        name = fn_.attr if isinstance(fn_, ast.Attribute) else getattr(fn_, 'id', '')
                        if name in ('skipTest', 'fail', 'exit', '_exit', 'abort', 'assert_never') or re.match(r'_?raise', name):
                            C[name if not name.startswith(('raise', '_raise')) else '*raise*()'] += 1
            for node in ast.walk(tree):
                if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    for i, st in enumerate(node.body[:-1]):
                        if isinstance(st, (ast.Return, ast.Raise)):
                            C['dead statements after return/raise in a function body'] += 1
                            break
print(dict(C))
