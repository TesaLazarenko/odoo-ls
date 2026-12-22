from typing import TypedDict


class Probe:
    def m(self):
        return 1

    def take(self, a):
        return a


class Lazy:
    def __getattr__(self, name):
        return Probe()


lazy = Lazy()
lazy.anything
lazy.anything.m(1)          # dynamic: no diagnostics, only hover/completion


class Meta(type):
    def __getattr__(cls, name):
        return Probe()

    def __call__(cls, *args, **kwargs):
        return Probe()


class WithMeta(metaclass=Meta):
    pass


WithMeta.dynamic
WithMeta(1, 2, 3)
made = WithMeta(1, 2, 3)
made.m(1)                   # dynamic: no diagnostics, only hover/completion


class D(TypedDict("D", {"p": Probe})):
    pass


class W(type.__new__(type, "Tmp", (), {})):
    pass
