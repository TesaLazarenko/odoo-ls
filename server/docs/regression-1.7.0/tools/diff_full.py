# Strict diff of the diagnostics of the workspace files: full range, code, severity, message.
# usage: diff_full.py a.json b.json [path_filter]  -> prints differing entries, exit 1 if any
import json, sys
def load(p, flt):
    d = json.load(open(p)); out = {}
    for e in d["events"]:
        if e.get("type") != "diagnostic": continue
        f = e.get("uri") or e.get("path") or e.get("file")
        if flt not in str(f): continue
        out[f] = sorted((dg["range"]["start"]["line"], dg["range"]["start"]["character"], dg["range"]["end"]["line"], dg["range"]["end"]["character"], dg.get("code"), dg.get("severity"), dg["message"]) for dg in e.get("diagnostics", []))
    return out
flt = sys.argv[3] if len(sys.argv) > 3 else "/ws/"
a = load(sys.argv[1], flt); b = load(sys.argv[2], flt)
n = 0
for f in sorted(set(a) | set(b)):
    sa, sb = set(a.get(f, [])), set(b.get(f, []))
    for x in sorted(sa - sb): print("A only", f, x); n += 1
    for x in sorted(sb - sa): print("B only", f, x); n += 1
print(f"{len(set(a)|set(b))} files, {sum(len(v) for v in a.values())} vs {sum(len(v) for v in b.values())} diagnostics, {n} differences")
sys.exit(1 if n else 0)
