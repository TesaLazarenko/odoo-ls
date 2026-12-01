"""Count `from odoo.tools import ormcache|cache` and `tools.ormcache` attribute uses. usage: python3 -I ormcache.py ROOT..."""
import ast, os, sys
imp = attr = 0; files = set()
for root in sys.argv[1:]:
    for dp, dn, fn in os.walk(root):
        dn[:] = [d for d in dn if d not in ("node_modules", ".git", "static")]
        for f in fn:
            if not f.endswith(".py"): continue
            p = os.path.join(dp, f)
            try: t = ast.parse(open(p, "rb").read())
            except Exception: continue
            for n in ast.walk(t):
                if isinstance(n, ast.ImportFrom) and n.module in ("odoo.tools", "openerp.tools") and any(a.name in ("ormcache", "cache") for a in n.names):
                    imp += 1; files.add(p)
                if isinstance(n, ast.Attribute) and n.attr in ("ormcache",) and isinstance(n.value, ast.Name) and n.value.id == "tools":
                    attr += 1; files.add(p)
print(f"from odoo.tools import ormcache: {imp}; tools.ormcache: {attr}; files: {len(files)}")
