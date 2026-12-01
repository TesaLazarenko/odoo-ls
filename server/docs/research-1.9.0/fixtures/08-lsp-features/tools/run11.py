import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
FILES = ["security/ir.model.access.csv", "i18n/uk.po", "views/thing_views.xml"]
c, init, texts = start(FILES)
H, D, R, C, RN, DH = "textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion", "textDocument/rename", "textDocument/documentHighlight"
CSV, PO, V = FILES
run(c, texts, [
 ("csv refs value w08_group", CSV, R, ",w08_group,", 3),
 ("csv refs model_w08_thing", CSV, R, "model_w08_thing,", 3),
 ("csv refs header model_id", CSV, R, "model_id:id", 2),
 ("csv highlight w08_group", CSV, DH, ",w08_group,", 3),
 ("csv rename w08_group", CSV, RN, ",w08_group,", 3),
 ("xml refs field total (view)", V, R, '<field name="total" groups="base', 15),
])
c.close()
