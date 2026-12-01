import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
FILES = ["models/probe_lsp.py", "models/thing.py"]
c, init, texts = start(FILES)
H, D, R, C = "textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion"
P, PY = FILES
run(c, texts, [
 ("mapped('qty') def", PY, D, "mapped('qty')", 9),
 ("mapped path def", P, D, "'line_ids.q'", 3),
 ("mapped path 2nd seg def", P, D, "'line_ids.q'", 10),
 ("lambda param hover", P, H, "t: t.tot", 3),
 ("lambda attr hover", P, H, "t.tot)", 0),
 ("things hover", P, H, "things.mapped", 2),
 ("filtered completion at t.", P, C, "t.tot)", 2),
 ("field qty refs (incl mapped?)", PY, R, "qty = fields", 1),
])
c.close()
