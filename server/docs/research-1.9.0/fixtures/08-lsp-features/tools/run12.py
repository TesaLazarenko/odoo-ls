import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run
FILES = ["views/thing_views.xml", "static/src/thing.js", "models/thing.py", "__manifest__.py"]
c, init, texts = start(FILES)
V, JS, PY, MAN = FILES
run(c, texts, [
 ("xml implementation button", V, "textDocument/implementation", 'name="action_confirm"', 8),
 ("xml typeHierarchy prepare record model", V, "textDocument/prepareTypeHierarchy", '<field name="res_model">w08', 26),
 ("xml callHierarchy prepare button", V, "textDocument/prepareCallHierarchy", 'name="action_confirm"', 8),
 ("js implementation", JS, "textDocument/implementation", "extends Component", 9),
 ("js references W08Thing", JS, "textDocument/references", "class W08Thing", 7),
 ("js rename prepare", JS, "textDocument/prepareRename", "class W08Thing", 7),
 ("js signatureHelp", JS, "textDocument/signatureHelp", "setup()", 6),
 ("py signatureHelp search(", PY, "textDocument/signatureHelp", "self.search([", 12),
 ("manifest completion data path", MAN, "textDocument/completion", "'views/thing_views.xml'", 7),
])
c.close()
