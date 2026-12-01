"""Counts XML constructs that odoo-ls navigation/references/rename do not cover (research 08)."""
import sys, os, re
from lxml import etree

SUB = {"list", "tree", "form", "kanban", "graph", "pivot", "calendar"}
def walk(root):
    c = dict.fromkeys(["files", "views", "inherit_no_model", "inherit_no_model_fields", "subview_fields", "subview_fields_samename",
                       "eval_ref", "groups_non_button", "groups_multi", "menu_parent", "xpath_name", "expr_attrs", "domain_ctx_attrs",
                       "function_tags", "template_inherit_id", "t_call", "t_field", "field_ref"], 0)
    for dp, dn, fn in os.walk(root):
        dn[:] = [d for d in dn if d not in ("static", "node_modules", "i18n", ".git")]
        for f in fn:
            if not f.endswith(".xml"):
                continue
            p = os.path.join(dp, f)
            try:
                tree = etree.parse(p, etree.XMLParser(recover=True, remove_comments=True))
            except Exception:
                continue
            r = tree.getroot()
            if r is None or r.tag not in ("odoo", "openerp", "data"):
                continue
            c["files"] += 1
            for el in r.iter():
                if not isinstance(el.tag, str):
                    continue
                if el.get("eval") and "ref(" in el.get("eval"): c["eval_ref"] += 1
                if el.tag == "field" and el.get("ref"): c["field_ref"] += 1
                g = el.get("groups")
                if g is not None:
                    if el.tag not in ("button", "menuitem", "template"): c["groups_non_button"] += 1
                    if "," in g: c["groups_multi"] += 1
                if el.tag == "menuitem" and el.get("parent"): c["menu_parent"] += 1
                if el.tag == "xpath" and "@name" in (el.get("expr") or ""): c["xpath_name"] += 1
                for a in ("invisible", "readonly", "required", "column_invisible", "attrs", "states"):
                    v = el.get(a)
                    if v and v not in ("1", "0", "True", "False", "true", "false"):
                        c["expr_attrs"] += 1
                for a in ("domain", "context", "filter_domain"):
                    if el.get(a) and el.tag in ("field", "filter", "button"):
                        c["domain_ctx_attrs"] += 1
                if el.tag == "function": c["function_tags"] += 1
                if el.tag == "template" and el.get("inherit_id"): c["template_inherit_id"] += 1
                if el.get("t-call"): c["t_call"] += 1
                if el.get("t-field"): c["t_field"] += 1
            for rec in r.iter("record"):
                if rec.get("model") != "ir.ui.view":
                    continue
                c["views"] += 1
                fields = {f.get("name"): f for f in rec.findall("field")}
                arch = fields.get("arch")
                if "inherit_id" in fields and "model" not in fields:
                    c["inherit_no_model"] += 1
                    if arch is not None:
                        c["inherit_no_model_fields"] += sum(1 for x in arch.iter("field") if x.get("name"))
                if arch is None:
                    continue
                for fld in arch.iter("field"):
                    for sub in fld:
                        if isinstance(sub.tag, str) and sub.tag in SUB:
                            names = [x.get("name") for x in sub.iter("field") if x.get("name")]
                            c["subview_fields"] += len(names)
    return c

for root in sys.argv[1:]:
    print(root, walk(root))
