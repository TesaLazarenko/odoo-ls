import sys, os, json, time
sys.path.insert(0, os.path.dirname(__file__))
from lsp import Client, CAPS, uri, pos_of

W = os.environ.get("W08", os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
WS = W + "/ws"
M = WS + "/w08_lsp"
LANG = {".py": "python", ".xml": "xml", ".csv": "csv", ".js": "javascript", ".po": "po", ".scss": "scss", ".toml": "toml"}

def start(files, caps=CAPS, extra_env=None):
    env = dict(os.environ)
    env["XDG_CACHE_HOME"] = W + "/xdg"
    c = Client(W + "/logs", env=env)
    t0 = time.time()
    init = c.request("initialize", {"processId": None, "rootUri": uri(WS), "capabilities": caps,
                                     "workspaceFolders": [{"uri": uri(WS), "name": "ws"}]})
    c.notify("initialized", {})
    r = c.wait_for(lambda m: m.get("method") == "$Odoo/loadingStatusUpdate" and m.get("params") == "stop", 300)
    print("# loaded in %.1fs" % (time.time() - t0), "ok" if r else "TIMEOUT", file=sys.stderr)
    texts = {}
    for f in files:
        p = M + "/" + f if not f.startswith("/") else f
        txt = open(p).read()
        texts[f] = (p, txt)
        c.notify("textDocument/didOpen", {"textDocument": {"uri": uri(p), "languageId": LANG.get(os.path.splitext(p)[1], "plaintext"), "version": 1, "text": txt}})
    c.wait_for(lambda m: m.get("method") == "$Odoo/loadingStatusUpdate" and m.get("params") == "stop", 30)
    c.drain(2)
    return c, init, texts
