# odoo_facts.py: what Odoo itself says about the requests of strict_guards.py (requests.json in /work), by FACTS_MODE:
# - classes (plain Python, no database): every addon of the sources imported, the model classes Odoo's MetaModel
#   registered for each module: the modules declaring a model (`_name`), a member of a model (its classes, the
#   models it inherits, `_inherits` parents) or a member of any model;
# - closures (odoo shell on a database with base only): what Odoo's installer marks to install with each set of
#   modules (button_install, then rolled back);
# - xids (odoo shell on a database with the modules of the XML ids): whether each XML id exists; and
#   `record.__class__(env, ids, prefetch_ids)` builds a record set.
import json, os, sys
MODE = os.environ['FACTS_MODE']
req = json.load(open('/work/requests.json'))

if MODE == 'classes':
    import importlib, collections, traceback
    sys.path = ['/src', '/extra', '/tmp/deps'] + [p for p in sys.path if p and 'dist-packages' not in p]
    import odoo
    from odoo.tools import config
    config.parse_config(['--addons-path=/src/addons,/src/odoo/addons'])
    from odoo.modules import module as odoo_module
    odoo_module.initialize_sys_path()
    try:
        from odoo.orm.models import MetaModel
        defs_of = MetaModel._module_to_models__
    except ImportError:
        from odoo.models import MetaModel
        defs_of = MetaModel.module_to_models
    names = sorted({m for base in ('/src/odoo/addons', '/src/addons') for m in os.listdir(base) if os.path.isfile(f'{base}/{m}/__manifest__.py')})
    failed = {}
    for m in names:
        try:
            importlib.import_module('odoo.addons.' + m)
        except BaseException as e:
            failed[m] = f'{type(e).__name__}: {e}'[:300]
    defs = [c for cs in list(defs_of.values()) for c in cs]
    by_model = collections.defaultdict(list)
    for c in defs: by_model[c._name].append(c)
    def inherits(c):
        i = c.__dict__.get('_inherit') or getattr(c, '_inherit', None) or []
        return [i] if isinstance(i, str) else list(i)
    def model_declarers(model):
        return sorted({c._module for c in by_model.get(model, []) if model not in inherits(c)})
    def member_declarers(model, name, seen=None):
        seen = seen if seen is not None else set()
        if model in seen: return set()
        seen.add(model); out = set()
        for c in by_model.get(model, []):
            if name in c.__dict__: out.add(c._module)
            for parent in inherits(c):
                if parent != model: out |= member_declarers(parent, name, seen)
            for parent in (getattr(c, '_inherits', None) or {}):
                out |= member_declarers(parent, name, seen)
        return out
    facts = {'modules': names, 'import_failed': failed,
             'models': {m: model_declarers(m) for m in req['models']},
             'fields': {f'{model}|{name}': sorted(member_declarers(model, name)) for model, name in req['members'] if model},
             'members': {name: sorted({c._module for c in defs if name in c.__dict__}) for model, name in req['members'] if not model}}
    json.dump(facts, open('/work/facts-classes.json', 'w'), indent=0)
    print('RESULT classes: modules', len(names), 'imported', len(names) - len(failed), 'failed', sorted(failed), 'model classes', len(defs))

elif MODE == 'closures':
    Module = env['ir.module.module']
    known = set(Module.search([]).mapped('name'))
    out, errors = {}, {}
    for roots in req['closures']:
        key = ','.join(sorted(set(roots)))
        mods = Module.search([('name', 'in', list(roots))])
        try:
            mods.filtered(lambda m: m.state == 'uninstalled').button_install()
            out[key] = sorted(Module.search([('state', 'in', ['installed', 'to install', 'to upgrade'])]).mapped('name'))
        except Exception as e:
            errors[key] = f'{type(e).__name__}: {e}'[:300]
        env.cr.rollback()
        env.invalidate_all()
    unknown = sorted({r for roots in req['closures'] for r in roots} - known)
    json.dump({'closures': out, 'errors': errors, 'unknown': unknown}, open('/work/facts-closures.json', 'w'), indent=0)
    print('RESULT closures', len(out), 'errors', len(errors), 'unknown modules', unknown)

elif MODE == 'xids':
    found = {x: (env.ref(x, raise_if_not_found=False) or env['ir.module.module'])._name if env.ref(x, raise_if_not_found=False) else False for x in req['xids']}
    partners = env['res.partner'].search([], limit=2)
    built = partners.__class__(env, tuple(partners.ids), tuple(partners.ids))
    constructor = type(built) is type(partners) and built.ids == partners.ids
    installed = sorted(env['ir.module.module'].search([('state', '=', 'installed')]).mapped('name'))
    json.dump({'xids': found, 'class_constructor': constructor, 'installed': installed}, open('/work/facts-xids.json', 'w'), indent=0)
    print('RESULT xids', sum(1 for v in found.values() if v), 'of', len(found), 'found; __class__(env, ids, prefetch_ids) builds the record set:', constructor)
