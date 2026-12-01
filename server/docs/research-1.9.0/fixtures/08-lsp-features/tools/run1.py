import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M, W
from probe import run, short
from lsp import uri

FILES = ["models/thing.py", "views/thing_views.xml", "data/thing_data.xml", "report/thing_report.xml",
         "security/ir.model.access.csv", "__manifest__.py", "i18n/uk.po", "static/src/thing.js", "static/src/thing.scss",
         "static/src/thing.xml", W + "/ws/odools.toml"]
c, init, texts = start(FILES)
TOML = FILES[-1]
H, D, R, C, PR, RN, DH, IMP = ("textDocument/hover", "textDocument/definition", "textDocument/references", "textDocument/completion",
    "textDocument/prepareRename", "textDocument/rename", "textDocument/documentHighlight", "textDocument/implementation")
PY, V, DA, REP, CSV, MAN, PO, JS, SC, OWL = FILES[:10]
probes = [
 # python
 ("py field hover", PY, H, "partner_id = fields", 2),
 ("py depends string def", PY, D, "'line_ids.qty'", 11),
 ("py depends string completion", PY, C, "'line_ids.qty'", 10),
 ("py domain string def", PY, D, "'partner_id.name'", 13),
 ("py env.ref def", PY, D, "'w08_lsp.w08_group'", 12),
 ("py env.ref refs", PY, R, "'w08_lsp.w08_group'", 12),
 ("py field name refs", PY, R, "    name = fields.Char()", 5),
 ("py field name rename", PY, RN, "    name = fields.Char()", 5),
 ("py field total refs", PY, R, "total = fields", 1),
 ("py field total rename", PY, RN, "total = fields", 1),
 ("py field qty refs (line)", PY, R, "qty = fields", 1),
 ("py method refs", PY, R, "def action_confirm", 6),
 ("py model name refs", PY, R, "_name = 'w08.thing'", 10),
 ("py compute= def", PY, D, "'_compute_total'", 3),
 ("py implementation", PY, IMP, "def action_confirm", 6),
 # xml views
 ("xml field name hover", V, H, '<field name="partner_id" domain', 15),
 ("xml field name def", V, D, '<field name="partner_id" domain', 15),
 ("xml nested o2m list field name def", V, D, '<field name="name"/>', 15, {"nth": 1}),
 ("xml nested o2m list field qty def", V, D, '<field name="qty"/>', 14),
 ("xml nested o2m list field qty hover", V, H, '<field name="qty"/>', 14),
 ("xml inherit view field def (no model)", V, D, '<field name="name" position', 15),
 ("xml inherit view field partner_id def", V, D, '<field name="partner_id"/>', 15),
 ("xml xpath @name def", V, D, "@name='total'", 8),
 ("xml domain attr field def", V, D, "('name', '!='", 3),
 ("xml invisible expr field def", V, D, 'invisible="not total"', 16),
 ("xml context attr def", V, D, "'default_name'", 3),
 ("xml button name def", V, D, 'name="action_confirm"', 8),
 ("xml button groups def", V, D, 'groups="base.group_user"/>', 14),
 ("xml field groups def", V, D, 'groups="base.group_system"', 14),
 ("xml inherit_id ref def", V, D, 'ref="w08_thing_form"', 6),
 ("xml res_model text def", V, D, '<field name="res_model">w08', 26),
 ("xml action domain text def", V, D, "[('total'", 4),
 ("xml menuitem parent def", V, D, 'parent="w08_menu_root"', 10),
 ("xml menuitem action def", V, D, 'action="w08_thing_action"', 10),
 ("xml menuitem groups 2nd def", V, D, 'base.group_system"/>', 6),
 ("xml menuitem groups 1st def", V, D, 'groups="base.group_user,', 12),
 ("xml record id refs", V, R, 'id="w08_thing_action"', 6),
 ("xml field name refs", V, R, '<field name="partner_id" domain', 15),
 ("xml field name rename", V, RN, '<field name="partner_id" domain', 15),
 ("xml completion field name", V, C, '<field name="partner_id" domain', 15),
 ("xml completion ref", V, C, 'ref="w08_thing_form"', 8),
 ("xml completion record model", V, C, 'model="ir.ui.view">', 9, {"nth": 0}),
 ("xml completion groups", V, C, 'groups="base.group_system"', 13),
 ("xml hover record model", V, H, 'model="ir.ui.view">', 9),
 ("xml hover ref", V, H, 'ref="w08_thing_form"', 6),
 ("xml documentHighlight field", V, DH, '<field name="partner_id" domain', 15),
 # data xml
 ("data ref def", DA, D, 'ref="base.main_partner"', 7),
 ("data eval ref() def", DA, D, "ref('base.group_user')", 7),
 ("data record field def", DA, D, '<field name="partner_id" ref', 15),
 ("data <function> model def", DA, D, '<function model="w08.thing"', 18),
 ("data <function> name def", DA, D, 'name="action_confirm"', 8),
 ("data record model hover", DA, H, 'model="w08.thing"', 9),
 # qweb report
 ("qweb t-call server tmpl def", REP, D, 't-call="web.html_container"', 12),
 ("qweb t-field def", REP, D, 't-field="doc.name"', 13),
 ("qweb template inherit_id def", REP, D, 'inherit_id="report_thing"', 14),
 ("qweb template id refs", REP, R, 'id="report_thing"', 6),
 # csv
 ("csv hover model_id", CSV, H, "model_w08_thing,", 3),
 ("csv def model_id", CSV, D, "model_w08_thing,", 3),
 ("csv def group base.group_user", CSV, D, "base.group_user", 7),
 ("csv def group local w08_group", CSV, D, ",w08_group,", 3),
 ("csv def header", CSV, D, "model_id:id", 2),
 ("csv completion value", CSV, C, "base.group_user", 7),
 ("csv refs local id", CSV, R, "access_w08_thing,", 3),
 # manifest
 ("manifest depends hover", MAN, H, "'web'", 2),
 ("manifest depends def", MAN, D, "'web'", 2),
 ("manifest depends refs", MAN, R, "'web'", 2),
 ("manifest depends completion", MAN, C, "'web'", 2),
 ("manifest data path def", MAN, D, "'views/thing_views.xml'", 5),
 ("manifest asset bundle def", MAN, D, "'web.assets_backend'", 5),
 ("manifest assets path def", MAN, D, "'w08_lsp/static/src/thing.js'", 10),
 # po
 ("po hover xmlid", PO, H, "w08_lsp.field_w08_thing__name", 10),
 ("po def xmlid", PO, D, "w08_lsp.field_w08_thing__name", 10),
 ("po def action", PO, D, "w08_lsp.w08_thing_action", 10),
 # js
 ("js hover Component", JS, H, "extends Component", 9),
 ("js def template string", JS, D, '"w08_lsp.Thing"', 3),
 ("owl xml t-name def", OWL, D, 't-name="w08_lsp.Thing"', 10),
 ("owl xml this.count hover", OWL, H, "this.count", 6),
 # scss / toml
 ("scss hover", SC, H, "$o-brand-primary", 3),
 ("scss def", SC, D, "$o-brand-primary", 3),
 ("toml hover", TOML, H, "odoo_path", 2),
 ("toml completion", TOML, C, "odoo_path", 2),
]
ok = run(c, texts, probes)
# per-file requests
for f in FILES:
    path, txt = texts[f]
    td = {"textDocument": {"uri": uri(path)}}
    rng = {"start": {"line": 0, "character": 0}, "end": {"line": txt.count("\n"), "character": 0}}
    out = []
    for m, extra in [("textDocument/documentSymbol", {}), ("textDocument/foldingRange", {}), ("textDocument/documentLink", {}),
                     ("textDocument/semanticTokens/full", {}), ("textDocument/inlayHint", {"range": rng}), ("textDocument/codeLens", {}),
                     ("textDocument/formatting", {"options": {"tabSize": 4, "insertSpaces": True}})]:
        r = c.request(m, dict(td, **extra), timeout=60)
        if "__dead__" in r: out.append(m + "=DEAD"); break
        res = r.get("result")
        if "error" in r: s = "ERR"
        elif res is None: s = "null"
        elif isinstance(res, dict) and "data" in res: s = "%d tok" % (len(res["data"]) // 5)
        elif isinstance(res, list): s = "%d" % len(res)
        else: s = "?"
        out.append("%s=%s" % (m.split("/")[-1], s))
    print("%-30s %s" % (short(path), "  ".join(out)))
ws = c.request("workspace/symbol", {"query": "w08_thing_form"})
print("workspace/symbol w08_thing_form:", [ (s["name"], s.get("location",{}).get("uri","")[-30:]) for s in (ws.get("result") or [])][:8])
ws = c.request("workspace/symbol", {"query": "w08.thing"})
print("workspace/symbol w08.thing:", [ (s["name"], s.get("location",{}).get("uri","")[-30:]) for s in (ws.get("result") or [])][:8])
# diagnostics published for our files
last = {}
for m in c.seen:
    if m.get("method") == "textDocument/publishDiagnostics" and "/w08_lsp/" in m["params"]["uri"]:
        last[m["params"]["uri"]] = m["params"]["diagnostics"]
for u, ds in last.items():
    for d in ds:
        print("DIAG", short(u), d["range"]["start"]["line"] + 1, d.get("code"), d["message"][:100])
c.close()
