import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
FILES = ["models/probe_compl.py"]
c, init, texts = start(FILES)
H, D, R, C = "textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion"
P = FILES[0]
run(c, texts, [
 ("comprehension target t hover", P, H, "for t in things", 4),
 ("comprehension elt t hover", P, H, "[t.name", 1),
 ("comprehension elt .name hover", P, H, "[t.name", 4),
 ("comprehension iter things hover", P, H, "in things]", 4),
 ("comprehension n hover", P, H, "[n for n", 1),
 ("with item self hover", P, H, "with self.env", 6),
 ("with item env hover", P, H, "with self.env", 11),
 ("with item cr hover", P, H, "self.env.cr.savepoint", 10),
 ("with body things hover", P, H, "things.action_confirm", 2),
 ("has_group hover", P, H, "has_group(", 3),
])
c.close()
