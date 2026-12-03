"""Minimal LSP stdio client for the odoo-ls binary (research 08)."""
import json, os, subprocess, threading, time, queue

B = os.environ.get("B", "odoo_ls_server")

class Client:
    def __init__(self, logs, env=None):
        os.makedirs(logs, exist_ok=True)
        self.p = subprocess.Popen([B, "--logs-directory", logs, "--log-level", "warn"], cwd=os.path.join(os.path.dirname(os.path.abspath(__file__)), *[".."] * 5),
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env)
        self.lock = threading.Lock()
        self.responses = {}
        self.notes = queue.Queue()
        self.seen = []
        self.next_id = 0
        threading.Thread(target=self._reader, daemon=True).start()

    def _write(self, msg):
        body = json.dumps(msg).encode()
        with self.lock:
            self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
            self.p.stdin.flush()

    def _reader(self):
        out = self.p.stdout
        while True:
            length = 0
            while True:
                line = out.readline()
                if not line:
                    self.notes.put({"method": "__eof__"})
                    return
                line = line.strip()
                if not line:
                    break
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":")[1])
            msg = json.loads(out.read(length))
            if "method" in msg and "id" in msg:
                m = msg["method"]
                if m == "workspace/configuration":
                    res = [{"selectedProfile": "default"} for _ in msg["params"].get("items", [1])]
                else:
                    res = None
                try:
                    self._write({"jsonrpc": "2.0", "id": msg["id"], "result": res})
                except Exception:
                    pass
            elif "id" in msg:
                self.responses[msg["id"]] = msg
            else:
                self.notes.put(msg)

    def request(self, method, params, timeout=180):
        self.next_id += 1
        i = self.next_id
        self._write({"jsonrpc": "2.0", "id": i, "method": method, "params": params})
        end = time.time() + timeout
        while time.time() < end:
            if i in self.responses:
                return self.responses.pop(i)
            if self.p.poll() is not None:
                return {"__dead__": self.p.returncode}
            time.sleep(0.01)
        return {"__timeout__": True}

    def notify(self, method, params):
        self._write({"jsonrpc": "2.0", "method": method, "params": params})

    def wait_for(self, pred, timeout):
        end = time.time() + timeout
        while time.time() < end:
            try:
                m = self.notes.get(timeout=max(0.01, end - time.time()))
            except queue.Empty:
                return None
            self.seen.append(m)
            if m.get("method") == "__eof__":
                return m
            if pred(m):
                return m
        return None

    def drain(self, t=0.5):
        self.wait_for(lambda m: False, t)

    def close(self):
        try:
            self.request("shutdown", None, timeout=10)
            self.notify("exit", None)
        except Exception:
            pass
        try:
            self.p.wait(timeout=10)
        except Exception:
            self.p.kill()

CAPS = {
    "textDocument": {
        "hover": {"contentFormat": ["markdown", "plaintext"]},
        "completion": {"completionItem": {"snippetSupport": False}},
        "definition": {"linkSupport": True},
        "declaration": {"linkSupport": True},
        "documentSymbol": {"hierarchicalDocumentSymbolSupport": True},
        "rename": {"prepareSupport": True},
        "codeAction": {"codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["quickfix"]}}},
        "semanticTokens": {"requests": {"full": {"delta": True}, "range": True}, "tokenTypes": [], "tokenModifiers": [], "formats": ["relative"]},
        "synchronization": {},
        "publishDiagnostics": {},
        "inlayHint": {}, "callHierarchy": {}, "typeHierarchy": {}, "foldingRange": {}, "documentLink": {},
        "signatureHelp": {}, "documentHighlight": {}, "codeLens": {}, "implementation": {},
    },
    "workspace": {"configuration": True, "workspaceFolders": True, "symbol": {}, "workspaceEdit": {"documentChanges": False}},
}

def uri(path):
    return "file://" + path

def pos_of(text, needle, delta=0, nth=0):
    idx = -1
    for _ in range(nth + 1):
        idx = text.index(needle, idx + 1)
    idx += delta
    line = text.count("\n", 0, idx)
    col = idx - (text.rfind("\n", 0, idx) + 1)
    return {"line": line, "character": col}
