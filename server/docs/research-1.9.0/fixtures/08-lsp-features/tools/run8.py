import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
from lsp import uri
FILES = ["models/probe_compl.py", "data/thing_data.xml", "views/thing_views.xml", "security/ir.model.access.csv"]
c, init, texts = start(FILES)
H, D, R, C = "textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion"
P, DA, V, CSV = FILES
run(c, texts, [
 ("comprehension elt attr completion", P, C, "t.name for", 4),
 ("comprehension elt attr hover", P, H, "t.name for", 3),
 ("comprehension elt attr def", P, D, "t.name for", 3),
 ("with item completion", P, C, "self.env.cr.savepoint", 13),
 ("with item hover", P, H, "self.env.cr.savepoint", 13),
 ("with body completion", P, C, "things.action_confirm", 10),
 ("has_group def", P, D, "has_group('w08_lsp.w08_group')", 14),
 ("groups= kw def", P, D, "groups='w08_lsp.w08_group'", 12),
 ("refs of res.groups xml id (decl)", DA, R, 'id="w08_group"', 6),
 ("menuitem groups (local) def", V, D, 'groups="w08_group"', 10),
])
path, txt = texts[P]
r = c.request("textDocument/documentSymbol", {"textDocument": {"uri": uri(path)}})
def flat(syms, d=0):
    for s in syms:
        yield ("  " * d) + s["name"]
        yield from flat(s.get("children", []), d + 1)
print("outline:", list(flat(r["result"])))
path, txt = texts[DA]
r = c.request("textDocument/documentSymbol", {"textDocument": {"uri": uri(path)}})
print("xml outline:", list(flat(r["result"])))
c.close()
