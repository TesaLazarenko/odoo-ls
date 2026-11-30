# closure.py <odoo_root> <module> <target>...: is each target installed with module (depends + auto_install, as Odoo)?
import ast, os, sys
root = sys.argv[1]; major = int(os.path.basename(root).split('.')[0])
mans = {}
for base in [os.path.join(root, 'odoo', 'addons'), os.path.join(root, 'addons')]:
    for name in os.listdir(base):
        p = os.path.join(base, name, '__manifest__.py')
        if name not in mans and os.path.isfile(p):
            try: mans[name] = ast.literal_eval(open(p).read())
            except Exception: pass
def closure(roots):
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
            if not ai: continue
            if major >= 18 and m.get('countries'): continue
            trig = m.get('depends', []) if ai is True else ai
            if all(t in c for t in trig): q.append(n); added = True
        if not added: return c
def deps_only(module):
    c=set(); q=[module]
    while q:
        n=q.pop()
        if n in c or n not in mans: continue
        c.add(n); q.extend(mans[n].get('depends',[]))
    return c
mod = sys.argv[2]
cl = closure([mod]); plain = deps_only(mod)
for t in sys.argv[3:]:
    print(f"{mod} -> {t}: in depends={t in plain}, installed with it (auto_install)={t in cl}")
