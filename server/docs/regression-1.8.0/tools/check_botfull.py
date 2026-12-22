# check_botfull.py <integration bot.json> <new bot.json> <new whole-18.0.json> <tracked folder> [out] [odoo-confirmed-18.0.txt]
#   [lint-check.txt] [eslint-check.txt]:
# the diagnostics of a
# project run (Odoo's addons in the addons paths, the project tracked: -t) the new build no longer gives, recomputed from
# the raw outputs: each one must be in a file outside the tracked folder (`-t`: "Diagnostics will only be raised if they
# are in a file inside one of these directories"), and given identically (code, range, message) by the new build when
# Odoo is the tracked folder (whole-18.0), or else removed there too: its line in that regression, as Odoo confirmed it.
import json, os, sys, collections
def diags(path):
    """the diagnostics of each file as last published (a later publication replaces the earlier ones)"""
    last = {}
    for e in json.load(open(path))['events']:
        if e.get('type') == 'diagnostic': last[e['uri']] = e['diagnostics']
    out = collections.Counter()
    for uri, ds in last.items():
        for d in ds:
            r = d['range']
            out[(uri[7:], r['start']['line'], r['start']['character'], r['end']['line'], r['end']['character'], str(d.get('code')), d['message'])] += 1
    return out
base, new, whole = diags(sys.argv[1]), diags(sys.argv[2]), diags(sys.argv[3])
import re, xml.etree.ElementTree as ET
def rule(p, line, code):
    """the rule of an OLS diagnostic of the server, checked on the source: OLS05071 a `t-name` without its module as
    prefix, OLS05075 a template as the root element of the file; the lint rules (oxc) are not checked here"""
    module = p.split('/addons/')[-1].split('/')[0]
    if code == 'OLS05071':
        names = [m[1] for m in re.findall(r't-name=(["\'])(.*?)\1', open(p).read().split('\n')[line - 1])]
        return f"t-name {names} without '{module}.': {bool(names) and all(not n.startswith(module + '.') for n in names)}"
    if code == 'OLS05075':
        root = ET.parse(p).getroot()
        return f"root element <{root.tag}{' t-name' if 't-name' in root.attrib else ''}>: {root.tag == 't'}"
    return None
tracked = os.path.realpath(sys.argv[4]) + os.sep
# the lint diagnostics checked with acorn (js_rules_check.js) and with ESLint 8 (eslint_check.js): path:line[:col] -> line
acorn, eslint = {}, {}
if len(sys.argv) > 7:
    for l in open(sys.argv[7]):
        if l.startswith(('OK ', 'NO ')): acorn[':'.join(l.split()[1].split(':')[:2]) + ' ' + l.split()[2]] = l.strip()
if len(sys.argv) > 8:
    for l in open(sys.argv[8]):
        if l.startswith(('OK ', 'NO ')):
            rid = l.split()[2]; code = 'oxc_' + (f"unicorn({rid.split('/')[1]})" if rid.startswith('unicorn/') else f"eslint({rid})")
            eslint.setdefault(':'.join(l.split()[1].split(':')[:2]) + ' ' + code, []).append(l.strip())
confirmed = {}
if len(sys.argv) > 6:
    for l in open(sys.argv[6]):
        if l.startswith(('OK A ', 'NO A ')):
            k = ' '.join(l.split(' | ')[0].split()[2:4]); confirmed[k] = l.strip()
gone = base - new
lines, counts = [], collections.Counter()
for k, n in sorted(gone.items()):
    p, line, code = k[0], k[1] + 1, k[5]
    outside = not os.path.realpath(p).startswith(tracked)
    same = whole.get(k, 0) >= n
    status = 'given identically when Odoo is tracked' if same else 'NOT given when Odoo is tracked'
    key = f"{code} {p.split('.odoo-src/')[-1]}:{line}"
    removed = None if same else confirmed.get(key)
    if removed: status += ': removed in the regression of Odoo 18.0, ' + removed.split(' | ', 1)[1]
    counts[(outside, same)] += n
    ok = outside and (same or (removed or '').startswith('OK'))
    checked = rule(p, line, code)
    if checked: status += f' | on the source: {checked}'; ok = ok and checked.endswith('True')
    key = f"{p.split('.odoo-src/')[-1]}:{line} {code}"
    if code.startswith('oxc') and same:
        a = acorn.get(key)
        status += f" | acorn: {a.split(' | ')[-1] if a else 'not checked'}"
        ok = ok and bool(a) and a.startswith('OK')
        e = eslint.get(key)
        if e: status += ' | ESLint 8: ' + e[0].split(' | ', 1)[1]
    lines.append(f"{'OK' if ok else '??'} {p.split('.odoo-src/')[-1]}:{line} {code} x{n} | outside the tracked folder: {outside} | {status}")
summary = [f"# diagnostics of the integration build not given by the new one: {sum(gone.values())}; new ones: {sum((new - base).values())}",
           f"# outside the tracked folder and given identically with Odoo tracked: {counts[(True, True)]}",
           f"# outside the tracked folder, not given with Odoo tracked either (removed in the regression of Odoo 18.0): {counts[(True, False)]}",
           f"# inside the tracked folder: {counts[(False, True)] + counts[(False, False)]}",
           f"# the lint diagnostics given identically checked with acorn: {sum(1 for l in lines if ' | acorn: ' in l)}, the rule's statement true there: {sum(1 for l in lines if ' | acorn: ' in l and l.startswith('OK'))}"]
text = '\n'.join(summary + lines) + '\n'
open(sys.argv[5], 'w').write(text) if len(sys.argv) > 5 else None
print('\n'.join(summary)); print('\n'.join(l for l in lines if not l.startswith('OK')))
