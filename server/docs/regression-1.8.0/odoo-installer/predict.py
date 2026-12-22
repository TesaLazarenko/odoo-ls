# predict.py <addons dir> <modules,...>: what Odoo installs for these modules (depends + auto_install, as closure.py)
import ast, os, sys
addons, roots = sys.argv[1], sys.argv[2].split(',')
mans = {}
for n in os.listdir(addons):
    p = os.path.join(addons, n, '__manifest__.py')
    if os.path.isfile(p):
        m = ast.literal_eval(open(p).read())
        if m.get('installable', True): mans[n] = m
c = set(); q = list(roots) + ['base']
while True:
    while q:
        n = q.pop()
        if n in c or n not in mans: continue
        c.add(n); q.extend(mans[n].get('depends', []))
    added = False
    for n, m in mans.items():
        if n in c: continue
        ai = m.get('auto_install', False)
        if not ai or m.get('countries'): continue
        trig = m.get('depends', []) if ai is True else ai
        if all(t in c for t in trig): q.append(n); added = True
    if not added: break
print('\n'.join(sorted(c)))
