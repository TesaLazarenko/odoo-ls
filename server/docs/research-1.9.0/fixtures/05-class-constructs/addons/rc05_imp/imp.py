# Names given by a module __getattr__ (PEP 562) of Odoo itself.
from odoo import tools
from odoo.addons.web.controllers import main            # web/controllers/__init__.py: __getattr__('main') (18.0+)
from odoo.tests.common import Form                      # odoo/tests/common.py: __getattr__('Form') (18.0), deprecated
from odoo.tools import ormcache                         # odoo/tools/__init__.py: __getattr__('ormcache') (20.0), deprecated

tools.ormcache
from pygments.lexers import PythonLexer                 # typeshed stub: `def __getattr__(name: str): ...  # incomplete module`
from encodings import utf_8                             # typeshed stdlib/encodings/__init__.pyi has a module __getattr__
