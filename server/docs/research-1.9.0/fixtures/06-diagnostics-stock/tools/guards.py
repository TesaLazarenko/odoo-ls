import json,sys,os,re
d=json.load(open(os.environ.get('OLS_SCRATCH','/tmp/ols-research')+'/research/w06/diags.json'))
code=sys.argv[1]; vers=sys.argv[2].split(','); excl=sys.argv[3] if len(sys.argv)>3 else None
pat=re.compile(r"in self\.env|in cls\.env|in env\b|_get\(|state|skipTest|SkipTest|_fields|env\.get\(|ensure_installed|noqa|skipIf|skipUnless|hasattr|raise_if_not_found|def |@tagged|except|try:")
seen=set()
for v in vers:
    for r in d[v]:
        if r['code']!=code: continue
        p=os.path.expanduser(f'~/odoo_linter/.odoo-src/{v}/'+r['path'])
        L=open(p,errors='replace').read().split('\n')
        t=L[r['line']-1].strip()
        if excl and re.search(excl,t): continue
        k=(r['path'],t)
        if k in seen: continue
        seen.add(k)
        print(f"== {v} {r['path']}:{r['line']} {r['msg'][:70]}\n   > {t[:140]}")
        # walk back to def
        hits=[]
        for i in range(r['line']-2, max(-1,r['line']-80), -1):
            s=L[i].strip()
            if pat.search(s): hits.append(f"     {i+1}: {s[:130]}")
            if s.startswith('def ') or s.startswith('class '): break
        for h in reversed(hits[:5]): print(h)
