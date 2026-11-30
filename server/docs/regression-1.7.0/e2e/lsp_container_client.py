import json, os, queue, subprocess, sys, threading, time
BIN, WS, PHASE = sys.argv[1], sys.argv[2], sys.argv[3]
FILE = os.path.join(WS, 'addons/lsp_mod/models/m.py'); URI = 'file://' + FILE
p = subprocess.Popen([BIN, '--logs-directory', os.path.dirname(WS) + '/logs-' + PHASE], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=os.environ)
msgs = queue.Queue(); refreshes = []; nid = [0]; responses = {}
def send(obj):
    data = json.dumps(obj).encode(); p.stdin.write(b'Content-Length: %d\r\n\r\n' % len(data) + data); p.stdin.flush()
def reader():
    while True:
        line = p.stdout.readline()
        if not line: return
        if not line.startswith(b'Content-Length'): continue
        n = int(line.split(b':')[1]); p.stdout.readline(); body = json.loads(p.stdout.read(n))
        if 'method' in body and 'id' in body:  # request from the server
            if body['method'] == 'workspace/configuration': send({'jsonrpc': '2.0', 'id': body['id'], 'result': [{'selectedProfile': 'default'}]})
            else:
                if body['method'] == 'workspace/diagnostic/refresh': refreshes.append(time.time())
                send({'jsonrpc': '2.0', 'id': body['id'], 'result': None})
        elif 'id' in body: responses[body['id']] = body
        else: msgs.put(body)
threading.Thread(target=reader, daemon=True).start()
def request(method, params, timeout=120):
    nid[0] += 1; i = nid[0]; send({'jsonrpc': '2.0', 'id': i, 'method': method, 'params': params}); t = time.time()
    while i not in responses:
        if time.time() - t > timeout: raise SystemExit(f'no answer to {method}')
        time.sleep(0.02)
    return responses.pop(i).get('result')
def notify(method, params): send({'jsonrpc': '2.0', 'method': method, 'params': params})
def wait_for(pred, timeout):
    t = time.time(); seen = []
    while time.time() - t < timeout:
        try: m = msgs.get(timeout=0.2)
        except queue.Empty: continue
        seen.append(m)
        if pred(m): return m, seen
    return None, seen
caps = {'textDocument': {'diagnostic': {'dynamicRegistration': False}, 'semanticTokens': {'requests': {'full': {'delta': True}, 'range': True}, 'tokenTypes': [], 'tokenModifiers': [], 'formats': ['relative']}, 'synchronization': {}},
        'workspace': {'configuration': True, 'workspaceFolders': True, 'diagnostics': {'refreshSupport': True}}}
init = request('initialize', {'processId': None, 'rootUri': None, 'capabilities': caps, 'workspaceFolders': [{'uri': 'file://' + WS, 'name': 'ws'}]})
sc = init['capabilities']
notify('initialized', {})
ready, before_ready = wait_for(lambda m: m.get('method') == '$Odoo/loadingStatusUpdate' and m.get('params') == 'stop', 240)
ok = lambda c, label: print(('OK  ' if c else 'FAIL') + ' ' + label)
if PHASE == 'features':
    ok('diagnosticProvider' in sc, 'diagnosticProvider declared for a pulling client')
    ok(sc['semanticTokensProvider'].get('range') is True and sc['semanticTokensProvider'].get('full') == {'delta': True}, 'semantic tokens range + delta declared')
    ok(sc.get('documentFormattingProvider') is True, 'formatting declared')
    ok(ready is not None, 'server initialized')
    text = open(FILE).read()
    notify('textDocument/didOpen', {'textDocument': {'uri': URI, 'languageId': 'python', 'version': 1, 'text': text}})
    _, seen = wait_for(lambda m: False, 5)
    pushed = [m for m in seen if m.get('method') == 'textDocument/publishDiagnostics' and m['params']['uri'] == URI and m['params']['diagnostics']]
    ok(not pushed, 'no diagnostics pushed for the open file')
    r = request('textDocument/diagnostic', {'textDocument': {'uri': URI}})
    codes = [d.get('code') for d in r.get('items', [])]
    ok(r.get('kind') == 'full' and 'OLS02001' in codes, f'pull: full report {codes}')
    r2 = request('textDocument/diagnostic', {'textDocument': {'uri': URI}, 'previousResultId': r.get('resultId')})
    ok(r2.get('kind') == 'unchanged', 'pull: unchanged with the same resultId')
    # an edit adds an unresolved import: the server validates the file again and asks the client to pull
    before = len(refreshes)
    notify('textDocument/didChange', {'textDocument': {'uri': URI, 'version': 2}, 'contentChanges': [{'range': {'start': {'line': 0, 'character': 0}, 'end': {'line': 0, 'character': 0}}, 'text': 'import missing_two_ols\n'}]})
    t = time.time()
    while len(refreshes) == before and time.time() - t < 60: time.sleep(0.1)
    ok(len(refreshes) > before, f'workspace/diagnostic/refresh requested after the edit ({time.time() - t:.1f} s)')
    r3 = request('textDocument/diagnostic', {'textDocument': {'uri': URI}, 'previousResultId': r.get('resultId')})
    codes3 = [d.get('code') for d in r3.get('items', [])]
    ok(r3.get('kind') == 'full' and codes3.count('OLS02001') == 2, f'pull after the edit: new full report {codes3}')
    _, seen = wait_for(lambda m: False, 1)
    pushed = [m for m in seen if m.get('method') == 'textDocument/publishDiagnostics' and m['params']['uri'] == URI and m['params']['diagnostics']]
    ok(not pushed, 'still nothing pushed for the open file')
    full = request('textDocument/semanticTokens/full', {'textDocument': {'uri': URI}})
    ok(full and full.get('resultId') and len(full['data']) > 0, f"semantic tokens full: {len(full['data']) // 5} tokens, resultId {full.get('resultId')}")
    delta = request('textDocument/semanticTokens/full/delta', {'textDocument': {'uri': URI}, 'previousResultId': full['resultId']})
    ok('edits' in delta and delta['edits'] == [], 'semantic tokens delta: no edit when nothing changed')
    # an edit: the delta from the tokens sent, applied to them, gives the new full tokens
    notify('textDocument/didChange', {'textDocument': {'uri': URI, 'version': 3}, 'contentChanges': [{'range': {'start': {'line': 12, 'character': 0}, 'end': {'line': 12, 'character': 0}}, 'text': '\n    def g(self):\n        return self.f()\n'}]})
    time.sleep(1.5)
    delta2 = request('textDocument/semanticTokens/full/delta', {'textDocument': {'uri': URI}, 'previousResultId': delta['resultId']})
    new_full = request('textDocument/semanticTokens/full', {'textDocument': {'uri': URI}})
    data = list(full['data'])
    for e in sorted(delta2.get('edits', []), key=lambda e: -e['start']):
        data[e['start']:e['start'] + e['deleteCount']] = e.get('data', [])
    ok(delta2.get('edits') and data == new_full['data'], f"semantic tokens delta after an edit: {len(delta2.get('edits', []))} edit(s) giving the {len(new_full['data']) // 5} new tokens")
    d = full['data']; lines_ = []; line = 0
    for i in range(0, len(d), 5):
        line += d[i]; lines_.append(line)
    first = lines_[0]
    rng = request('textDocument/semanticTokens/range', {'textDocument': {'uri': URI}, 'range': {'start': {'line': first, 'character': 0}, 'end': {'line': first + 1, 'character': 0}}})
    expected = sum(1 for l in lines_ if l == first)
    ok(rng and len(rng['data']) // 5 == expected and rng['data'][0] == first, f"semantic tokens range of line {first}: {len(rng['data']) // 5} of {len(lines_)} tokens (lines {lines_})")
    edits = request('textDocument/formatting', {'textDocument': {'uri': URI}, 'options': {'tabSize': 4, 'insertSpaces': True}})
    ok(edits and any('x = [1, 2]' in e['newText'] for e in edits), f'formatting: {edits}')
    notify('textDocument/didClose', {'textDocument': {'uri': URI}})
    m, _ = wait_for(lambda m: m.get('method') == 'textDocument/publishDiagnostics' and m['params']['uri'] == URI and m['params']['diagnostics'], 20)
    ok(m is not None and any(d.get('code') == 'OLS02001' for d in m['params']['diagnostics']), 'closed: the diagnostics are pushed again')
else:
    expect = PHASE == 'restart-expected'
    m = next((x for x in before_ready if x.get('method') == '$Odoo/restartNeeded'), None)
    if m is None:
        m, _ = wait_for(lambda m: m.get('method') == '$Odoo/restartNeeded', 30)
    ok(ready is not None, 'server initialized from the cached environment')
    ok((m is not None) == expect, ('$Odoo/restartNeeded after the container changed the copied directories' if expect else 'no restart asked when nothing changed'))
try:
    request('shutdown', None, 30); notify('exit', None)
except SystemExit: pass
p.wait(timeout=30); print('server exited', p.returncode)
