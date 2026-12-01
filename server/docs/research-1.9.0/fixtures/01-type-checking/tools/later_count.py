"""Unquoted annotations naming a module-level class/alias defined later in the file (legal only
with `from __future__ import annotations` or in a stub). Counts by context."""
import ast, os, sys
from collections import Counter
root = sys.argv[1]; c = Counter(); ex = []
for dp, dn, fn in os.walk(root):
    for f in fn:
        if not (f.endswith('.py') or f.endswith('.pyi')): continue
        p = os.path.join(dp, f)
        try: tree = ast.parse(open(p, encoding='utf-8').read())
        except Exception: continue
        future = any(isinstance(s, ast.ImportFrom) and s.module == '__future__' and any(a.name == 'annotations' for a in s.names) for s in tree.body)
        stub = f.endswith('.pyi')
        defs = {}
        for s in tree.body:
            if isinstance(s, ast.ClassDef): defs.setdefault(s.name, s.lineno)
            elif isinstance(s, ast.Assign):
                for t in s.targets:
                    if isinstance(t, ast.Name): defs.setdefault(t.id, s.lineno)
            elif isinstance(s, ast.TypeAlias): defs.setdefault(s.name.id, s.lineno)
        anns = []
        def walk(stmts, cls_line):
            for s in stmts:
                if isinstance(s, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    a = s.args
                    for x in a.posonlyargs + a.args + a.kwonlyargs + [a.vararg, a.kwarg]:
                        if x is not None and x.annotation is not None: anns.append((x.annotation, s.lineno, "sig"))
                    if s.returns is not None: anns.append((s.returns, s.lineno, "sig"))
                elif isinstance(s, ast.ClassDef):
                    walk(s.body, s.lineno)
                elif isinstance(s, ast.AnnAssign):
                    anns.append((s.annotation, s.lineno, "var"))
        walk(tree.body, None)
        for ann, line, where in anns:
            names = {x.id for x in ast.walk(ann) if isinstance(x, ast.Name)}
            # quoted names too
            for x in ast.walk(ann):
                if isinstance(x, ast.Constant) and isinstance(x.value, str):
                    try: names |= {y.id for y in ast.walk(ast.parse(x.value, mode='eval')) if isinstance(y, ast.Name)}
                    except SyntaxError: pass
            later = [n for n in names if n in defs and defs[n] > line]
            if later:
                quoted = isinstance(ann, ast.Constant) or any(isinstance(x, ast.Constant) and isinstance(x.value, str) for x in ast.walk(ann))
                key = 'stub' if stub else ('future' if future else ('quoted' if quoted else 'plain-runtime-error?'))
                c[key + '-' + where] += 1
                if key == 'future' and len(ex) < 6: ex.append(f'{p.replace(root, "")}:{line}: {ast.unparse(ann)}')
print(dict(c)); print('\n'.join(ex))
