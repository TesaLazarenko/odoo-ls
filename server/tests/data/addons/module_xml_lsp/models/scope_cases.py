from __future__ import annotations

from typing import overload

__all__ = ['scoped_function', 'ScopedClass']

scoped_total = 0


def scoped_function(scoped_arg, other_arg=1, *scoped_rest, **scoped_kw):
    scoped_arg = scoped_arg + other_arg
    if scoped_arg:
        scoped_arg = scoped_function(scoped_arg, other_arg=2)
    return [scoped_arg for scoped_arg in scoped_rest], lambda other_arg: other_arg + scoped_arg, scoped_kw


class ScopedClass:
    def method(self, scoped_vals: "ScopedClass", key="ScopedClass"):
        for scoped_val in scoped_vals:
            scoped_val = scoped_val
        else:
            scoped_val = None
        with open(key) as scoped_val:
            pass
        if (scoped_val := key):
            pass

        def inner():
            nonlocal scoped_val
            scoped_val = 2
            return scoped_val
        return inner, scoped_val

    def local_total(self):
        scoped_total = 0
        scoped_total += 1
        return scoped_total

    def global_total(self):
        global scoped_total
        scoped_total = 3
        return self.method(scoped_vals=1, key=scoped_total)

    def __init__(self, scoped_init):
        self.value = scoped_init

    @overload
    def signed(self, scoped_sign: int) -> int: ...

    @overload
    def signed(self, scoped_sign: str) -> str: ...

    def signed(self, scoped_sign):
        return scoped_sign


class ScopedChild(ScopedClass):
    def signed_child(self):
        return super().signed(scoped_sign=1)


def annotated(x: "ScopedClass", y: "list[ScopedClass]") -> "ScopedClass":
    z: "ScopedClass" = x
    return z or scoped_function(x, other_arg=z)


try:
    from .scope_uses import scoped_import
except ImportError:
    scoped_import = None


def imports():
    return scoped_import, scoped_total, ScopedChild(scoped_init=1), ScopedClass(scoped_init=2)


class ScopedBody:
    if scoped_total:
        from .scope_uses import scoped_helper
    else:
        def scoped_helper(self):
            return 1

    def go(self):
        return self.scoped_helper()
