try:
    from .base_b import X
except ImportError:
    from .base_a import X


class SameClassTwice(X):            # both definitions are the same class
    pass


SameClassTwice().m(1)               # probe: base kept?

try:
    import json as jx
except ImportError:
    jx = None


class ModuleOrNone(jx.JSONDecoder):  # like `import xlwt` / `xlwt = None` in odoo/tools/misc.py
    pass


def factory(name):
    return globals()[name]


class FromUnknownCall(factory("X")):  # a call whose result is unknown
    pass


class WithMetaclassHelper(type.__new__(type, "Tmp", (), {})):  # six.with_metaclass-like
    pass
