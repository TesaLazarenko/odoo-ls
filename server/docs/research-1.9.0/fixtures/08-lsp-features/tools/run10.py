import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
FILES = ["models/probe_compl.py"]
c, init, texts = start(FILES)
C = "textDocument/completion"
P = FILES[0]
run(c, texts, [
 ("with item completion self.en", P, C, "with self.env", 11),
 ("with item completion self.env.c", P, C, "with self.env.cr", 15),
 ("plain stmt completion self.env.u", P, C, "self.env.user.has_group", 10),
 ("plain stmt completion things.act", P, C, "things.action_confirm", 10),
])
c.close()
