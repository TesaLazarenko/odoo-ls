"""Counts `with` items (completion there is not implemented, completion.rs:278) and _rec_name / _rec_names_search assignments."""
import ast, os, sys
for root in sys.argv[1:]:
    w = wa = rec = recs = 0
    for dp, dn, fn in os.walk(root):
        dn[:] = [d for d in dn if d not in ("node_modules", ".git", "static")]
        for f in fn:
            if not f.endswith(".py"): continue
            try: t = ast.parse(open(os.path.join(dp, f), errors="ignore").read())
            except Exception: continue
            for n in ast.walk(t):
                if isinstance(n, (ast.With, ast.AsyncWith)):
                    w += 1
                    wa += sum(1 for i in n.items if isinstance(i.context_expr, (ast.Call, ast.Attribute)) and any(isinstance(x, ast.Attribute) for x in ast.walk(i.context_expr)))
                elif isinstance(n, ast.ClassDef):
                    for s in n.body:
                        if isinstance(s, ast.Assign) and any(isinstance(x, ast.Name) and x.id == "_rec_name" for x in s.targets): rec += 1
                        if isinstance(s, (ast.Assign, ast.AnnAssign)) and any(isinstance(x, ast.Name) and x.id == "_rec_names_search" for x in (s.targets if isinstance(s, ast.Assign) else [s.target])): recs += 1
    print(root.split("/")[-1] or root, "with:", w, "with items with attribute access:", wa, "_rec_name:", rec, "_rec_names_search:", recs)
