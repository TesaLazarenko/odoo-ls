"""Annotations whose `|` union has a TYPE_CHECKING name as a direct operand (lost today)."""
import ast, os, sys
from collections import Counter
root = sys.argv[1]
c = Counter(); ex = []
def is_tc(t):
    return (isinstance(t, ast.Name) and t.id == 'TYPE_CHECKING') or (isinstance(t, ast.Attribute) and t.attr == 'TYPE_CHECKING')
def names_def(stmts, out):
    for s in stmts:
        if isinstance(s, ast.ImportFrom) or isinstance(s, ast.Import):
            for a in s.names: out.add((a.asname or a.name).split('.')[0])
        elif isinstance(s, ast.Assign):
            for t in s.targets:
                if isinstance(t, ast.Name): out.add(t.id)
        elif isinstance(s, ast.AnnAssign) and isinstance(s.target, ast.Name): out.add(s.target.id)
        elif isinstance(s, (ast.ClassDef, ast.FunctionDef)): out.add(s.name)
        elif isinstance(s, ast.TypeAlias): out.add(s.name.id)
        elif isinstance(s, (ast.If, ast.Try)): names_def(s.body, out)
for dp, dn, fn in os.walk(root):
    for f in fn:
        if not f.endswith('.py'): continue
        p = os.path.join(dp, f)
        try: tree = ast.parse(open(p, encoding='utf-8').read())
        except Exception: continue
        tc = set()
        for n in ast.walk(tree):
            if isinstance(n, ast.If) and is_tc(n.test): names_def(n.body, tc)
        if not tc: continue
        anns = []
        for n in ast.walk(tree):
            if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)):
                a = n.args
                anns += [x.annotation for x in a.posonlyargs + a.args + a.kwonlyargs + [a.vararg, a.kwarg] if x is not None and x.annotation is not None]
                if n.returns is not None: anns.append(n.returns)
            elif isinstance(n, ast.AnnAssign): anns.append(n.annotation)
        for ann in anns:
            uses = {x.id for x in ast.walk(ann) if isinstance(x, ast.Name)} & tc
            if not uses: continue
            c['ann_with_tc'] += 1
            top_union = isinstance(ann, ast.BinOp) and isinstance(ann.op, ast.BitOr)
            def flat(e):
                if isinstance(e, ast.BinOp) and isinstance(e.op, ast.BitOr): return flat(e.left) + flat(e.right)
                return [e]
            if top_union:
                ops = flat(ann)
                if any(isinstance(o, ast.Name) and o.id in tc for o in ops):
                    c['top_union_with_tc_operand'] += 1
                    if len(ex) < 8: ex.append(f'{p.replace(root, "")}:{ann.lineno}: {ast.unparse(ann)}')
            elif isinstance(ann, ast.Name):
                c['bare_tc_name'] += 1
            else:
                c['other_form'] += 1
print(dict(c)); print('\n'.join(ex))
