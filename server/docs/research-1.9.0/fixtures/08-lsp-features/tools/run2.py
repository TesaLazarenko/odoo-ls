import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run, short
from lsp import uri
FILES = ["report/thing_report.xml", "views/thing_views.xml", "models/thing.py"]
c, init, texts = start(FILES)
H, D, R, C = "textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion"
REP, V, PY = FILES
probes = [
 ("qweb hover template id", REP, H, 'id="report_thing"', 6),
 ("qweb def template id", REP, D, 'id="report_thing"', 6),
 ("qweb hover inherit_id", REP, H, 'inherit_id="report_thing"', 14),
 ("qweb def inherit_id", REP, D, 'inherit_id="report_thing"', 14),
 ("qweb refs inherit_id", REP, R, 'inherit_id="report_thing"', 14),
 ("view hover record id", V, H, 'id="w08_thing_form"', 6),
 ("view refs record id", V, R, 'id="w08_thing_form"', 6),
 ("py hover method", PY, H, "def action_confirm", 6),
]
run(c, texts, probes)
for m in ["textDocument/typeDefinition", "textDocument/selectionRange", "workspace/executeCommand", "textDocument/onTypeFormatting", "textDocument/linkedEditingRange"]:
    path, txt = texts[PY]
    params = {"textDocument": {"uri": uri(path)}, "position": {"line": 7, "character": 6}, "positions": [{"line": 7, "character": 6}], "command": "x", "arguments": [], "ch": "x", "options": {"tabSize": 4, "insertSpaces": True}}
    r = c.request(m, params, timeout=15)
    print(m, "->", json.dumps(r)[:200])
    if "__dead__" in r: break
c.close()
