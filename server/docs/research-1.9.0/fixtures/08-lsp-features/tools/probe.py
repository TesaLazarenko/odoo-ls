import sys, os, json
sys.path.insert(0, os.path.dirname(__file__))
from start import start, M
from lsp import uri, pos_of

def short(u):
    return u.replace("file://", "").replace(M + "/", "").replace(os.environ.get("O", "odoo").rstrip("/") + "/", "O/")

def summarize(method, r):
    if "__dead__" in r or "__timeout__" in r:
        return "!! " + json.dumps(r)
    if "error" in r:
        return "ERROR " + json.dumps(r["error"])[:150]
    res = r.get("result")
    if res is None:
        return "null"
    if method == "textDocument/hover":
        v = res["contents"]["value"] if isinstance(res["contents"], dict) else str(res["contents"])
        return "hover: " + v.replace("\n", " ")[:110]
    if method in ("textDocument/definition", "textDocument/declaration", "textDocument/implementation", "textDocument/references", "textDocument/documentHighlight"):
        if isinstance(res, dict): res = [res]
        out = []
        for l in res:
            u = l.get("targetUri") or l.get("uri")
            rg = l.get("targetSelectionRange") or l.get("range")
            out.append("%s:%d:%d" % (short(u) if u else "-", rg["start"]["line"] + 1, rg["start"]["character"]))
        return "%d -> %s" % (len(out), ", ".join(sorted(out))[:400])
    if method == "textDocument/completion":
        items = res["items"] if isinstance(res, dict) else res
        return "%d items: %s" % (len(items), ", ".join(i["label"] for i in items[:12]))
    if method == "textDocument/prepareRename":
        return "prepare: " + json.dumps(res)[:150]
    if method == "textDocument/rename":
        ch = res.get("changes") or {}
        return "; ".join("%s@%s" % (short(u), ",".join("%d:%d" % (e["range"]["start"]["line"] + 1, e["range"]["start"]["character"]) for e in es)) for u, es in ch.items())
    if method == "textDocument/signatureHelp":
        return "sig: " + (res["signatures"][0]["label"] if res.get("signatures") else "none")
    return json.dumps(res)[:200]

def run(c, texts, probes):
    for p in probes:
        label, f, method, needle, delta = p[:5]
        extra = p[5] if len(p) > 5 else {}
        path, txt = texts[f]
        params = {"textDocument": {"uri": uri(path)}, "position": pos_of(txt, needle, delta, extra.get("nth", 0))}
        if method == "textDocument/references":
            params["context"] = {"includeDeclaration": True}
        if method == "textDocument/rename":
            params["newName"] = extra.get("newName", "renamed_x")
        r = c.request(method, params, timeout=120)
        print("%-45s %-28s %s" % (label, method.split("/")[-1], summarize(method, r)))
        sys.stdout.flush()
        if "__dead__" in r:
            return False
    return True
