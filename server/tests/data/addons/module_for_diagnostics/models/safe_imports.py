# Imports of modules outside the dependencies behind an except that catches their ImportError, asserted by
# tests/diagnostics/safe_imports.rs: one case per line, which must stay unique and ASCII-only.
try:
    import odoo.addons.module_1 as module_one
except ModuleNotFoundError:
    module_one = None
try:
    from odoo.addons.module_1 import models as module_one_models
except (ValueError, ImportError):
    module_one_models = None
try:
    import odoo.addons.module_2 as module_two
except Exception:
    module_two = None
try:
    import odoo.addons.module_2.models as module_two_models
except:  # noqa: E722
    module_two_models = None
try:
    import odoo.addons.module_1.models as unsafe_models  # noqa: F401
except KeyError:
    unsafe_models = None
