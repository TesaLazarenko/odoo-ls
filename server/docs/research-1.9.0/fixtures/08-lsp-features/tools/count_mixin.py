"""Model classes with an extra non-model Python base (members missing from completion, symbol_table_impl.rs:1969)."""
import ast, os, sys
for root in sys.argv[1:]:
    n = ex = 0
    for dp, dn, fn in os.walk(root):
        dn[:] = [d for d in dn if d not in ("node_modules", ".git", "static")]
        for f in fn:
            if not f.endswith(".py"): continue
            try: t = ast.parse(open(os.path.join(dp, f), errors="ignore").read())
            except Exception: continue
            for c in ast.walk(t):
                if not isinstance(c, ast.ClassDef) or len(c.bases) < 2: continue
                model = [b for b in c.bases if isinstance(b, ast.Attribute) and b.attr in ("Model", "AbstractModel", "TransientModel")]
                if model:
                    n += 1
                    if len(ex_list := [ast.unparse(b) for b in c.bases if b not in model]) and ex < 3:
                        ex += 1; print("   e.g.", os.path.join(dp, f).split("/addons/")[-1], c.name, ex_list)
    print(root, "model classes with another Python base:", n)
