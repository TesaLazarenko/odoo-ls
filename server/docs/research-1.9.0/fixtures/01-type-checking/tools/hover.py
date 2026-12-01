"""Hover probes over LSP. usage: hover.py <bin> <ws> <file> <line:needle[:offset]>...
line is 1-based; the hover is on the first occurrence of needle on that line (+offset)."""
import json, os, queue, subprocess, sys, threading, time
BIN, WS, FILE = sys.argv[1], sys.argv[2], sys.argv[3]
probes = sys.argv[4:]
URI = 'file://' + FILE
env = dict(os.environ)
p = subprocess.Popen([BIN, '--logs-directory', os.path.join(WS, '..', 'hlogs')], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env)
msgs = queue.Queue(); nid = [0]; responses = {}
def send(obj):
    data = json.dumps(obj).encode(); p.stdin.write(b'Content-Length: %d\r\n\r\n' % len(data) + data); p.stdin.flush()
def reader():
    while True:
        line = p.stdout.readline()
        if not line: return
        if not line.startswith(b'Content-Length'): continue
        n = int(line.split(b':')[1]); p.stdout.readline(); body = json.loads(p.stdout.read(n))
        if 'method' in body and 'id' in body:
            if body['method'] == 'workspace/configuration': send({'jsonrpc': '2.0', 'id': body['id'], 'result': [{'selectedProfile': 'default'}]})
            else: send({'jsonrpc': '2.0', 'id': body['id'], 'result': None})
        elif 'id' in body: responses[body['id']] = body
        else: msgs.put(body)
threading.Thread(target=reader, daemon=True).start()
def request(method, params, timeout=40):
    nid[0] += 1; i = nid[0]; send({'jsonrpc': '2.0', 'id': i, 'method': method, 'params': params}); t = time.time()
    while i not in responses:
        if time.time() - t > timeout: raise SystemExit(f'no answer to {method}')
        time.sleep(0.02)
    return responses.pop(i).get('result')
def notify(method, params): send({'jsonrpc': '2.0', 'method': method, 'params': params})
caps = {'textDocument': {'hover': {'contentFormat': ['markdown']}, 'synchronization': {}}, 'workspace': {'configuration': True, 'workspaceFolders': True}}
request('initialize', {'processId': None, 'rootUri': None, 'capabilities': caps, 'workspaceFolders': [{'uri': 'file://' + WS, 'name': 'ws'}]})
notify('initialized', {})
t = time.time()
while time.time() - t < 300:
    try: m = msgs.get(timeout=0.5)
    except queue.Empty: continue
    if m.get('method') == '$Odoo/loadingStatusUpdate' and m.get('params') == 'stop': break
opened = {}
for pr in probes:
    if '|' in pr:
        FILE, pr = pr.split('|'); FILE = os.path.join(os.path.dirname(sys.argv[3]), FILE)
    URI = 'file://' + FILE
    if FILE not in opened:
        text = open(FILE).read(); opened[FILE] = text.split('\n')
        notify('textDocument/didOpen', {'textDocument': {'uri': URI, 'languageId': 'python', 'version': 1, 'text': text}})
        time.sleep(2)
    lines = opened[FILE]
    parts = pr.split(':')
    ln = int(parts[0]); needle = parts[1]; off = int(parts[2]) if len(parts) > 2 else 0
    col = lines[ln - 1].find(needle) + off
    r = request('textDocument/hover', {'textDocument': {'uri': URI}, 'position': {'line': ln - 1, 'character': col}})
    v = (r or {}).get('contents', {})
    v = v.get('value', v) if isinstance(v, dict) else v
    v = ' '.join(str(v).split())
    print(f'{os.path.basename(FILE)}:{ln}:{needle}: {v[:220]}')
try:
    request('shutdown', None, timeout=20); notify('exit', None)
except SystemExit:
    pass
p.kill()
