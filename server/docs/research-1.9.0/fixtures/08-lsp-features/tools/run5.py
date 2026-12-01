import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
FILES = ["models/probe_more.py", "models/thing.py"]
c, init, texts = start(FILES)
H, D, R, C = "textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion"
P, PY = FILES
run(c, texts, [
 ("co-model py mixin member completion", P, C, "things.helper_m", 13),
 ("co-model py mixin member completion (prefix act)", P, C, "things.action_confirm", 10),
 ("co-model py mixin member def", P, D, "things.helper_m", 9),
 ("import completion symlinked file", P, C, "import linked_helper", 10),
 ("import completion non-symlink (thi)", P, C, "import linked_helper", 7),
 ("symlinked import def", P, D, "import LINKED", 9),
 ("_rec_name def", P, D, "'nope'", 2),
 ("_rec_name completion", P, C, "'nope'", 1),
])
for m in c.seen:
    if m.get("method") == "textDocument/publishDiagnostics" and "probe_more" in m["params"]["uri"]:
        last = m["params"]["diagnostics"]
print("DIAGS probe_more:", [(d["range"]["start"]["line"]+1, d.get("code"), d["message"][:60]) for d in last])
c.close()
