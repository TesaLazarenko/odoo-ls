import json,os,re,collections,sys
d=json.load(open(os.environ.get('OLS_SCRATCH','/tmp/ols-research')+'/research/w06/diags.json'))
def src(v,p):
    return open(os.path.expanduser(f'~/odoo_linter/.odoo-src/{v}/'+p),errors='replace').read().split('\n')
def tok(line,col):
    m=re.match(r"""['"]([^'"]*)['"]""",line[col:]) 
    return m.group(1) if m else None
def back(L,ln,pat,stop=r'^\s*(def |class )',n=80):
    for i in range(ln-2,max(-1,ln-1-n),-1):
        if re.search(pat,L[i]): return True
        if re.search(stop,L[i]): return False
    return False
def in_assert_raises(L,ln):
    ind=len(L[ln-1])-len(L[ln-1].lstrip())
    for i in range(ln-2,max(-1,ln-30),-1):
        s=L[i]; si=len(s)-len(s.lstrip())
        if s.strip() and si<ind:
            if re.search(r'with .*assertRaises|with .*assert_raises',s): return True
            if re.match(r'\s*(def |class )',s): return False
            ind=si
    return False
RULES=[]
def cls(v,r,L):
    c=r['code']; p=r['path']; line=L[r['line']-1] if r['line']-1<len(L) else ''; t=tok(line,r['col']); m=r['msg']
    st=line.strip()
    # ---- true / disputed first for specific known places
    if c in ('OLS03011','OLS03009','OLS03013','OLS03006','OLS03029','OLS03030','OLS03014','OLS03010') and '/tests/' in p and in_assert_raises(L,r['line']):
        return 'T-assertRaises: expected error in test'
    if c in ('OLS03014','OLS03011','OLS03002') and ((t and t.startswith('x_')) or re.search(r"\['x_\w+'\]|\[\"x_\w+\"\]",st) and c=='OLS03002' or re.search(r"\.\s*x_\w+ is not",m) or " x_" in m.split(':')[-1][:8]):
        return 'F01 x_ custom model/field'
    if c=='OLS03011' and 'x_active' in m: return 'F01 x_ custom model/field'
    if 'test_import_export' in p and c in ('OLS03002','OLS05001','OLS03016'): return 'F02 models declared in a loop'
    if c=='OLS03011' and 'BaseModel' in m: return 'F03 model is BaseModel/Model'
    if c=='OLS03014' and (p.endswith('test_account_inalterable_hash.py') or "order='id'" in st or 'arch_db' in st or 'Trigger COW' in st): return 'F03 model is BaseModel/Model'
    if c=='OLS03014' and st.startswith('@api.depends') and re.search(r'stock_replenish_mixin|hr_employee_base|hr_org_chart_mixin',p): return 'F05 depends/domain in an abstract model'
    if c=='OLS03011' and 'product_catalog_mixin' in p: return 'F05 depends/domain in an abstract model'
    if c=='OLS03014' and ('write_off_line_vals' in st or 'counterpart_account_id' in st): return 'F06 key popped by create override'
    if c=='OLS05069':
        a,b=map(int,re.findall(r'\d+',m)[:2])
        return 'F07 CSV row shorter than header' if a<b else 'T-CSV row longer than header (values lost)'
    if c=='OLS05001' and 'crm_iap_mine_industry' in st: return 'F07 CSV row shorter than header'
    if c=='OLS05001' and ('constraint_' in st): return 'F08 XML id made at runtime (constraint_)'
    if c in ('OLS05001','OLS05003') and ('__import__.' in st or 'base_import_module' in p): return 'F08 XML id made at runtime (import/__import__)'
    if c in ('OLS05001','OLS05003'):
        if re.search(r'test_asset_tag|mail_template_test|sms_template_test|hr\.employee_(sj|mw|eg)|test_convert\.|test_translation(_import)?\.test_translation|utm_medium_|utm\.new_ref|layout_template1|sample_import_caller|local_es\.',st):
            return 'F08 XML id made at runtime (convert_file/ir.model.data/fetch_or_create)'
    if c=='OLS01009': 
        if re.search(r'\.write\(',st): return 'S-OLS01009 other (multiple types)'
        return 'F09 override with another signature'
    if c=='OLS01007':
        if re.search(r'unaccent|_delayed_account_translator|_auto_install_template|_when_closed',st): return 'F10 function stored on an instance'
        if 'guess_mimetype' in st: return 'F10 annotation `callable` (builtin function)'
        if 'method(' in st: return 'F10 bound method through a tuple'
        if 'check_valid_signature_algorithm' in st: return 'T-call does not fit (TypeError in Odoo)'
        if '__init__' in m: return 'S-pypdf version (dynamic import)'
    if c=='OLS03024': return None  # decided below
    if c=='OLS05072': return 'F12 extension template t-name'
    if c=='OLS03003':
        if 'payment/models/res_country.py' in p: return 'F13 import in try/except ModuleNotFoundError'
        if 'sale_pdf_quote_builder' in p or 'test_l10n' in p: return 'F04 runtime check not read (import)'
        return 'T-import of a module outside dependencies'
    if c=='OLS02001' or c=='OLS01002' or c=='OLS01001':
        if 'collections.abc.Buffer' in m or (c=='OLS01002' and 'Buffer' in m): return 'F14 collections.abc.Buffer'
        if 'lxml.html._' in m: return 'F14 private name of an installed package'
        if 'werkzeug.urls' in m: return 'F14 werkzeug.urls (Odoo monkeypatch)'
        if 'pdf' in p: return 'S-pdf: dynamic/optional pypdf'
        if '__path__' in m: return 'F14 odoo.addons.__path__'
        return 'S-optional library / platform / environment'
    if c=='OLS03022': return 'F15 One2many on an Integer inverse'
    if c=='OLS05053': return 'F16 _inherits parent XML id'
    if c=='OLS03019':
        if 'new_sol' in st: return 'F17 assignment to a record of another model'
        return 'S-compute assigns another field (works; severity)'
    # guards
    if c in ('OLS03001','OLS03028','OLS03014','OLS03002','OLS05003','OLS03011'):
        if c=='OLS03011' and 'email_normalized' in m: return 'F04 runtime check not read (_fields then raise)'
        if 'paypal_email_account' in st: return 'F04 runtime check not read (_install_modules)'
        if re.search(r"(in self\.env|in cls\.env|in self\._fields|in self\.env\.registry|hasattr\(|_fields\.get\(|in line\b|in self\._fields|_fields and|_fields\b).*(and|or)\b",st) or re.search(r"not in self\.env.* or |in self\.env and |in self\._fields\s*$",st):
            return 'F04 runtime check not read (same and/or)'
        if re.search(r"'is_downpayment' in line",st): return 'F04 runtime check not read (same and/or)'
        if re.search(r"no_service_policy|has_subcontracting|adyen_merchant_account|debit_sequence|_myinvois_is_debit_notes_used",st) or (c=='OLS03028' and 'pos_adyen' in p) or ('l10n_my_edi' in p and c=='OLS03028'):
            return 'F04 runtime check not read (variable/helper)'
        if re.search(r'pos_preparation_display|pos\.prep\.display|product\.unspsc|iot\.device|account\.intrastat|sdd\.mandate|documents\.|google\.drive|account\.tax\.unit|whatsapp|wa_|account\.direct\.debit|industry_fsm|account_intrastat\.|product_unspsc\.|l10n_es_reports|invoicing_switch_threshold|recurring_invoice|hr\.employee',st) and c!='OLS03028':
            if 'l10n_cz' in p: return 'T-Enterprise model without a check'
            return 'F04 runtime check on a module not in the addons path'
        if c=='OLS03001' and re.search(r'l10n_hu_edi/tests/common|l10n_fr_pdp|mail/tests/common',p): return 'F04 runtime check not read (variable/helper)'
    return None
res={v:collections.Counter() for v in d}; ex=collections.defaultdict(list)
for v in d:
    for r in d[v]:
        L=src(v,r['path'])
        k=cls(v,r,L)
        if r['code']=='OLS03024':
            line=L[r['line']-1]
            k='F11 plain class in a function' if not re.search(r'models\.(Model|AbstractModel|TransientModel)|Mock\w*Model',line) else 'S-model class in a function (server limit, info)'
        if k is None: k='U '+r['code']
        res[v][k]+=1; ex[k].append(f"{v[:2]} {r['path']}:{r['line']}")
keys=sorted(set().union(*[set(c) for c in res.values()]))
for k in keys: print(f"{k:60s} {res['18.0'][k]:4d} {res['19.0'][k]:4d} {res['20.0'][k]:4d}")
if len(sys.argv)>1:
    for e in ex[sys.argv[1]]: print(e)
json.dump({k:ex[k] for k in ex},open(os.environ.get('OLS_SCRATCH','/tmp/ols-research')+'/research/w06/classes.json','w'),indent=0)

UMAP={'U OLS01003':'F19 base class with several definitions','U OLS01008':'T-call does not fit (TypeError in Odoo)','U OLS01010':'T-call does not fit (TypeError in Odoo)',
'U OLS03006':'F20 empty tuple domain','U OLS03009':'T-assertRaises: expected error in test','U OLS03010':'F21 starred list in a domain',
'U OLS03011':'T-field does not exist (real defect)','U OLS03014':'T-field does not exist (real defect)','U OLS03016':'T-field does not exist (real defect)',
'U OLS03018':'T-method does not exist (real defect)','U OLS03020':'S-test models shadowing on purpose','U OLS03023':'S-One2many on a model sharing ids (public view)',
'U OLS03028':'T-member only from modules outside dependencies (load order)','U OLS04016':'S-set instead of list in manifest assets','U OLS05039':'S-ref="" (sets False)',
'U OLS05071':'S-style: template name without module','U OLS05075':'S-style: template at file root','U OLS05076':'T-duplicate field in XML record',
'U OLS06000':'S-template of an abstract JS base class','U OLS06001':'T-JS import outside dependencies (test tour)'}
final={v:collections.Counter() for v in d}
for v in d:
    for k,n in res[v].items():
        k2=UMAP.get(k,k)
        final[v][k2]+=n
# manual moves: account/models/product.py OLS03001 -> F04 and/or ; payment_asiapay OLS03001 -> T ; mrp_subcontracting -> S ; html/web_editor -> S ; U OLS03002: mrp skip -> S dead, l10n_cz -> T, l10n_ro_edi_stock -> T dead
for v in d:
    n=final[v].pop('U OLS03001',0)
    rows=[e for e in ex['U OLS03001'] if e.startswith(v[:2])]
    for e in rows:
        if 'account/models/product.py' in e: final[v]['F04 runtime check not read (same and/or)']+=1
        elif 'payment_asiapay' in e: final[v]['T-model outside dependencies (test)']+=1
        else: final[v]['S-model outside dependencies, reachable only with it']+=1
    final[v].pop('U OLS03002',0)
    for e in [e for e in ex['U OLS03002'] if e.startswith(v[:2])]:
        if 'mrp/tests' in e: final[v]['S-dead code (skipped test, removed model)']+=1
        else: final[v]['T-model does not exist (real defect)']+=1
print()
keys=sorted(set().union(*[set(c) for c in final.values()]))
tot={v:collections.Counter() for v in d}
for k in keys:
    print(f"{k:62s} {final['18.0'][k]:4d} {final['19.0'][k]:4d} {final['20.0'][k]:4d}")
    for v in d: tot[v][k[0]]+=final[v][k]
for v in d: print(v, dict(tot[v]), sum(tot[v].values()))
