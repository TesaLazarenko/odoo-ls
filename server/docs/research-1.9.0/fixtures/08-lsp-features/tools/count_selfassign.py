"""`x = A if x is None else x` (self reference in the value, python_arch_eval.rs:539): count, how many on an annotated
parameter, and the diagnostics of the --parse result on later lines of the same function that use x."""
import ast, json, os, sys
root, parse_json = sys.argv[1], (sys.argv[2] if len(sys.argv) > 2 else None)
diags = {}
if parse_json:
    last = {}
    for e in json.load(open(parse_json))["events"]:
        if e.get("type") == "diagnostic":
            last[e["uri"]] = e["diagnostics"]
    for u, ds in last.items():
        p = u.replace("file://", "")
        for d in ds:
            diags.setdefault(p, []).append((d["range"]["start"]["line"] + 1, d.get("code"), d["message"]))
total = annotated = 0
hits = []
for dp, dn, fn in os.walk(root):
    dn[:] = [d for d in dn if d not in ("node_modules", ".git", "static")]
    for f in fn:
        if not f.endswith(".py"): continue
        path = os.path.join(dp, f)
        try: t = ast.parse(open(path, errors="ignore").read())
        except Exception: continue
        for func in ast.walk(t):
            if not isinstance(func, (ast.FunctionDef, ast.AsyncFunctionDef)): continue
            params = {a.arg: a for a in func.args.args + func.args.kwonlyargs + func.args.posonlyargs}
            for n in ast.walk(func):
                if not (isinstance(n, ast.Assign) and len(n.targets) == 1 and isinstance(n.targets[0], ast.Name)): continue
                name = n.targets[0].id
                v = n.value
                selfref = isinstance(v, ast.IfExp) and any(isinstance(x, ast.Name) and x.id == name for x in (v.body, v.orelse))
                if not selfref: continue
                total += 1
                if name in params and params[name].annotation is not None:
                    annotated += 1
                uses = {x.lineno for x in ast.walk(func) if isinstance(x, ast.Name) and x.id == name and x.lineno > n.lineno}
                for (line, code, msg) in diags.get(path, []):
                    if line in uses:
                        hits.append((path.replace(root, ""), line, code, msg[:80]))
print(root, "self-referencing conditional assignments:", total, "on annotated parameters:", annotated, "diagnostics on later uses:", len(hits))
for h in hits[:15]: print("  ", h)
