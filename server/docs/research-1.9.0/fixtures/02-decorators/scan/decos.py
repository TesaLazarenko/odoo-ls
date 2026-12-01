import ast, sys, os, collections, json
root = sys.argv[1]
fn_decos = collections.Counter(); cls_decos = collections.Counter()
files = collections.defaultdict(set)
def name(e):
    if isinstance(e, ast.Call): e = e.func
    parts = []
    while isinstance(e, ast.Attribute):
        parts.append(e.attr); e = e.value
    if isinstance(e, ast.Name): parts.append(e.id)
    else: parts.append('?')
    return '.'.join(reversed(parts))
nfiles = 0
for dp, dn, fns in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git')]
    for f in fns:
        if not f.endswith('.py'): continue
        p = os.path.join(dp, f)
        try: tree = ast.parse(open(p, 'rb').read())
        except Exception: continue
        nfiles += 1
        for node in ast.walk(tree):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                for d in node.decorator_list:
                    n = name(d); fn_decos[n] += 1; files[n].add(p)
            elif isinstance(node, ast.ClassDef):
                for d in node.decorator_list:
                    n = 'class:' + name(d); cls_decos[n] += 1; files[n].add(p)
json.dump({'files': nfiles, 'fn': fn_decos, 'cls': cls_decos, 'nfiles': {k: len(v) for k, v in files.items()}}, open(sys.argv[2], 'w'))
