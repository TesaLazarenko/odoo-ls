import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
FILES = ["models/probe_more.py"]
c, init, texts = start(FILES)
P = FILES[0]
run(c, texts, [("import completion zz_", P, "textDocument/completion", "import zz_plain", 10)])
c.close()
