import collections
import enum
import importlib
from collections import namedtuple
from typing import NamedTuple, TypedDict
from .probe import Probe


class A(namedtuple("A", "x y")):
    def own(self):
        return self.x


A(1, 2).own(1)                      # probe own method


class B(collections.namedtuple("B", ["x"])):
    pass


class C(NamedTuple("C", [("p", Probe)])):
    pass


C(Probe()).p.m(1)                   # probe field of functional NamedTuple base


class D(TypedDict("D", {"p": Probe})):
    pass


class E(type("EBase", (Probe,), {})):
    pass


E().m(1)                            # probe: base made by type()


def make_base():
    class Inner(Probe):
        pass
    return Inner


class F(make_base()):               # base returned by a factory
    pass


F().m(1)                            # probe


try:
    from enum import StrEnum
except ImportError:
    class StrEnum(str, enum.Enum):
        pass


class G(StrEnum):                   # base defined twice: try / except ImportError
    X = "x"


if hasattr(Probe, "m"):
    class HBase(Probe):
        pass
else:
    class HBase:
        pass


class H(HBase):                     # base defined in if / else
    pass


mod = importlib.import_module(".probe", __package__)
Alias1, Alias2 = mod.Probe, mod.Probe


class I(Alias1):                    # base from a dynamic import, tuple-unpacked
    pass


Alias3 = mod.Probe


class J(Alias3):                    # same, plain assignment
    pass


K_BASE = Probe if True else object


class K(K_BASE):                    # conditional expression
    pass
