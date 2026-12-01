"""Nested o2m/m2m subview fields whose name is also a field of the outer view (lower bound of wrong resolutions)."""
import sys, os
from lxml import etree
SUB = {"list", "tree", "form", "kanban"}
def nested(el):
    a = el.getparent()
    while a is not None:
        if a.tag in SUB and a.getparent() is not None and a.getparent().tag == "field" and a.getparent().get("name") != "arch":
            return True
        a = a.getparent()
    return False
for root in sys.argv[1:]:
    total = same = views_with = 0
    for dp, dn, fn in os.walk(root):
        dn[:] = [d for d in dn if d not in ("static", "node_modules", "i18n", ".git")]
        for f in fn:
            if not f.endswith(".xml"): continue
            try: r = etree.parse(os.path.join(dp, f), etree.XMLParser(recover=True, remove_comments=True)).getroot()
            except Exception: continue
            if r is None: continue
            for rec in r.iter("record"):
                if rec.get("model") != "ir.ui.view": continue
                arch = [x for x in rec.findall("field") if x.get("name") == "arch"]
                if not arch: continue
                outer, inner = set(), []
                for fld in arch[0].iter("field"):
                    if not fld.get("name"): continue
                    (inner.append(fld.get("name")) if nested(fld) else outer.add(fld.get("name")))
                total += len(inner)
                s = [n for n in inner if n in outer]
                same += len(s)
                views_with += bool(s)
    print(root, "nested fields:", total, "also outer field:", same, "views:", views_with)
