from .probe import Probe


class Lazy:
    def __getattr__(self, name):
        return Probe()


lz = Lazy()
lz.anything                         # dynamic, correct in Python
lz.anything.m(1)                    # probe: __getattr__ return type


class Proxy:
    def __getattribute__(self, name):
        return object.__getattribute__(self, name)


Proxy().whatever


class Meta(type):
    def __getattr__(cls, name):
        return Probe()

    def __call__(cls, *args, **kwargs):
        return Probe()


class WithMeta(metaclass=Meta):
    def __init__(self):
        pass


WithMeta.dynamic                    # class-level __getattr__ via metaclass
WithMeta(1, 2, 3)                   # metaclass __call__ takes anything
WithMeta().m(1)                     # probe: metaclass __call__ returns Probe


class Target:
    pass


for name in ("alpha", "beta"):
    setattr(Target, name, Probe())

Target.alpha                        # set by setattr
Target().alpha.m(1)                 # probe

Made = type("Made", (Probe,), {"extra": 1})
Made().m(1)                         # probe: type() with bases
Made.extra

ns = {}
exec("class FromExec: pass", ns)
FromExec = ns["FromExec"]
FromExec()


class Gen:
    def m(self, a):
        return a


Gen.m2 = Gen.m
Gen().m2(1)                         # assigned on class after
Gen().m2(1, 2)                      # probe (wrong in Python: m takes 2)


class Desc:
    def __get__(self, obj, objtype=None):
        return Probe()


class UsesDesc:
    d = Desc()


UsesDesc().d.m(1)                   # probe descriptor __get__ result


def _plain(x):
    return x


class Registry:
    def __init__(self, flag):
        # like odoo/modules/registry.py: self.unaccent = _unaccent if ... else lambda x: x
        self.unaccent = _plain if flag else (lambda x: x)
        self.on_close = lambda: None


reg = Registry(True)
reg.unaccent("a")                   # correct in Python: a function in the instance __dict__ is not bound
reg.on_close()                      # correct in Python
reg.late = _plain                   # like account/models/ir_module.py: registry._auto_install_template = try_loading
reg.late("a")                       # correct in Python
Registry.on_class = _plain          # on the class: bound, so...
reg.on_class()                      # ...correct in Python (x is reg)
