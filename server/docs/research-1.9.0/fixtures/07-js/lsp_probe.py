"""lsp_probe.py BIN WS PROBES.json: start the server over stdio on the workspace WS (its odools.toml), wait for the
end of loading, open each file of the probes and send hover / definition / completion at the `|` of each marker.
PROBES.json: [{"file": "addons/m/static/src/x.js", "marker": "this.|orm", "method": "hover"}, ...]
Prints one line per probe: what the server answers (a hover's first line, the definitions' files:lines, completion labels),
then the diagnostics last published for the opened files."""
import json, os, queue, subprocess, sys, threading, time
BIN, WS, PROBES = sys.argv[1], os.path.abspath(sys.argv[2]), sys.argv[3]
p = subprocess.Popen([BIN, '--logs-directory', os.path.join(WS, 'logs')], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                     stderr=subprocess.DEVNULL, env=os.environ, cwd=os.path.join(os.path.dirname(os.path.abspath(__file__)), *['..'] * 4))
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
            send({'jsonrpc': '2.0', 'id': body['id'], 'result': [{'selectedProfile': 'default'}] if body['method'] == 'workspace/configuration' else None})
        elif 'id' in body: responses[body['id']] = body
        else: msgs.put(body)
threading.Thread(target=reader, daemon=True).start()
def request(method, params, timeout=60):
    nid[0] += 1; i = nid[0]; send({'jsonrpc': '2.0', 'id': i, 'method': method, 'params': params}); t = time.time()
    while i not in responses:
        if time.time() - t > timeout: return {'error': 'timeout'}
        time.sleep(0.02)
    r = responses.pop(i)
    return r.get('result') if 'error' not in r else {'error': r['error'].get('message')}
def notify(method, params): send({'jsonrpc': '2.0', 'method': method, 'params': params})
caps = {'textDocument': {'hover': {'contentFormat': ['markdown', 'plaintext']}, 'completion': {'completionItem': {'snippetSupport': False}},
                         'synchronization': {}}, 'workspace': {'configuration': True, 'workspaceFolders': True}}
request('initialize', {'processId': None, 'rootUri': 'file://' + WS, 'capabilities': caps, 'workspaceFolders': [{'uri': 'file://' + WS, 'name': 'ws'}]}, 300)
notify('initialized', {})
t = time.time()
while time.time() - t < 300:
    try: m = msgs.get(timeout=0.5)
    except queue.Empty: continue
    if m.get('method') == '$Odoo/loadingStatusUpdate' and m.get('params') == 'stop': break
print(f'loaded in {time.time() - t:.1f} s')
opened = set()
for probe in json.load(open(PROBES)):
    path = os.path.join(WS, probe['file']); uri = 'file://' + path; text = open(path).read()
    if path not in opened:
        lang = {'.js': 'javascript', '.xml': 'xml', '.py': 'python'}[os.path.splitext(path)[1]]
        notify('textDocument/didOpen', {'textDocument': {'uri': uri, 'languageId': lang, 'version': 1, 'text': text}}); opened.add(path); time.sleep(3)
    before, _, after = probe['marker'].partition('|'); at = text.index(before + after) + len(before)
    line = text.count('\n', 0, at); character = at - (text.rfind('\n', 0, at) + 1)
    params = {'textDocument': {'uri': uri}, 'position': {'line': line, 'character': character}}
    method = probe['method']; r = request('textDocument/' + method, params)
    if r is None or r == [] : out = 'nothing'
    elif isinstance(r, dict) and 'error' in r: out = 'error: ' + str(r['error'])
    elif method == 'hover':
        c = r['contents']; c = c.get('value') if isinstance(c, dict) else str(c)
        out = ' '.join(c.replace('```', ' ').split())[:160]
    elif method == 'definition':
        locs = r if isinstance(r, list) else [r]
        out = ', '.join(f"{(l.get('uri') or l.get('targetUri')).split('/addons/')[-1]}:{(l.get('range') or l.get('targetSelectionRange'))['start']['line'] + 1}" for l in locs)
    else:
        items = r['items'] if isinstance(r, dict) else r
        out = f'{len(items)} items: ' + ', '.join(i['label'] for i in items[:12])
    print(f"{method:10} {probe['file'].split('/')[-1]} {probe['marker']!r}: {out}")
time.sleep(5)
last = {}
while not msgs.empty():
    m = msgs.get()
    if m.get('method') == 'textDocument/publishDiagnostics': last[m['params']['uri']] = m['params']['diagnostics']
for uri, ds in last.items():
    if uri[len('file://'):] in opened:
        for d in ds: print(f"diagnostic {uri.split('/')[-1]}:{d['range']['start']['line'] + 1} {d.get('code')} {d['message'][:100]}")
request('shutdown', None, 10); notify('exit', None); time.sleep(1)
p.kill()
