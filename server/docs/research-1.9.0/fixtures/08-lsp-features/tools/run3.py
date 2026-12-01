import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from probe import run, short
from lsp import uri
FILES = ["models/probe_lsp.py", "views/thing_views.xml", "report/thing_report.xml", "models/thing.py"]
c, init, texts = start(FILES)
H, D, R, C, RN, PR, SH = "textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion", "textDocument/rename", "textDocument/prepareRename", "textDocument/signatureHelp"
P, V, REP, PY = FILES
probes = [
 ("_inherit completion", P, C, "'res.part'", 9),
 ("_order completion", P, C, "'nam'", 4),
 ("Many2one comodel completion", P, C, "'w08.thi'", 8),
 ("related= completion", P, C, "'thing_id.na'", 12),
 ("compute= completion", P, C, "'_compute_co'", 12),
 ("depends completion", P, C, "'thing_id.tot'", 13),
 ("domain field completion", P, C, "('par'", 5),
 ("mapped path completion", P, C, "'line_ids.q'", 11),
 ("lambda attr completion", P, C, "t.tot)", 5),
 ("read_group 'total:sum' def", P, D, "'total:sum'", 3),
 ("read_group groupby def", P, D, "['partner_id']", 4),
 ("write dict key def", P, D, "{'tot'", 3),
 ("write dict key completion", P, C, "{'tot'", 5),
 ("with_context kw def", P, D, "default_name=", 3),
 ("env.ref menuitem def", P, D, "'w08_lsp.w08_menu_root'", 12),
 ("env.ref template def", P, D, "'w08_lsp.report_thing'", 12),
 ("env.ref completion", P, C, "'w08_lsp.w08_m'", 14),
 ("signature help", P, SH, "things.action_confirm()", 22),
 ("xml menuitem id hover", V, H, 'id="w08_menu_root"', 6),
 ("xml menuitem id refs", V, R, 'id="w08_menu_root"', 6),
 ("xml template id hover", REP, H, 'id="report_thing"', 6),
 ("prepareRename xml id", V, PR, 'id="w08_thing_action"', 6),
 ("rename xml id", V, RN, 'id="w08_thing_action"', 6),
 ("prepareRename xml field", V, PR, '<field name="partner_id" domain', 15),
 ("prepareRename model str", PY, PR, "_name = 'w08.thing'", 11),
 ("rename model str", PY, RN, "_name = 'w08.thing'", 11, {"newName": "w08.item"}),
 ("rename field qty (line)", PY, RN, "qty = fields", 1),
]
run(c, texts, probes)
c.close()
