"""Constructor calls that are right at run time and look wrong at first sight; the wrong ones are marked."""
import abc
import dataclasses
import functools
from collections import namedtuple
from dataclasses import dataclass, field, KW_ONLY, InitVar  # noqa: F401
from enum import Enum
from typing import NamedTuple, ClassVar, Generic, TypeVar
import attr
import attrs
from pydantic import BaseModel

T = TypeVar('T')


@dataclass
class DA:
    a: int


class DPlain(DA):
    pass


@dataclass
class DB(DPlain):
    b: int = 0


DB(1, 2)


@dataclass
class R1(DA):
    b: int = 0


@dataclass
class R2(DA):
    c: int = 0


@dataclass
class Diamond(R1, R2):
    d: int = 0


Diamond(1)
Diamond(1, 2, 3, 4)


@dataclass
class IFBase:
    x: int
    y: int = 0


@dataclass
class IFChild(IFBase):
    x: int = field(init=False)

    def __post_init__(self):
        self.x = 3


IFChild(5)
IFChild()


@dataclass
class DefBase:
    x: int = 5


@dataclass
class DefChild(DefBase):
    x: int


DefChild()


@dataclass
class DefLater:
    x: int
    x = 5


DefLater()


@dataclass(kw_only=True)
class KwFalse:
    a: int = field(kw_only=False)
    b: int = 0


KwFalse(1, b=2)


@dataclass
class KwBase:
    _: KW_ONLY
    a: int = 0


@dataclass
class KwChild(KwBase):
    b: int = 0


KwChild(1, a=2)


@dataclass
class CV:
    a: "ClassVar[int]"
    b: int = 0


CV(1)
CV()


@dataclass
class Cond:
    if True:
        a: int
    b: int = 0


Cond(1, 2)


def add_env(init):
    @functools.wraps(init)
    def wrapper(self, *args, **kwargs):
        return init(self, 1, *args, **kwargs)
    return wrapper


class Deco:
    @add_env
    def __init__(self, env, a):
        self.a = a


Deco(5)


class IfInit:
    if abc:
        def __init__(self, a):
            self.a = a
    else:
        def __init__(self, a, b):
            self.a = a


IfInit(1)


class Meta(type):
    def __call__(cls, *args, **kwargs):
        return super().__call__(1, 2)


class MBase(metaclass=Meta):
    pass


class MChild(MBase):
    def __init__(self, a, b):
        self.a = a


MChild()


class NewOther:
    def __new__(cls, *args):
        return 5

    def __init__(self, a, b, c):
        pass


NewOther(1)


P1 = namedtuple('P1', ['x', 'y'], defaults=[None] * 2)
P1()
DEFAULTS = (1,)
P2 = namedtuple('P2', 'x y', defaults=DEFAULTS)
P2(1)
P3 = namedtuple('P3', 'x y')
P3.__new__.__defaults__ = (None,) * 2
P3()
P4 = namedtuple('P4', 'x def x', rename=True)
P4(1, 2, 3)
P5 = namedtuple('P5', 'x y', defaults=(None,) * 2)
P5(1)
P6 = namedtuple('P6', 'x y')
P6._make([1, 2])
P6(*[1, 2])


class NTsub(namedtuple('NTsub', 'x y')):
    def __new__(cls, x):
        return super().__new__(cls, x, x)


NTsub(1)


class NT2(NamedTuple):
    a: int
    b: int = 0


class NT3(NT2):
    def __new__(cls, *a):
        return super().__new__(cls, 1)


NT3()


@attr.s
class Priv:
    _x = attr.ib()


Priv(x=1)


@attrs.define
class Priv2:
    _x: int
    __y: int = 0
    z: int = attrs.field(default=0, alias='zed')


Priv2(x=1)
Priv2(1, zed=2)


@attr.s
class DecDef:
    a = attr.ib()
    b = attr.ib()

    @b.default
    def _b(self):
        return 5


DecDef(1)


@attr.s
class NoAuto:
    a = attr.ib()
    n: int


NoAuto(1)


@attrs.define
class Mixed:
    a = attrs.field()
    n: int


Mixed(1)


class Plan(Enum):
    A = (1, 2)

    def __init__(self, a, b):
        self.a = a


Plan((1, 2))


class A0:
    def __init__(self, a):
        pass


class B0:
    def __init__(self, a, b):
        pass


def pick(flag):
    klass = A0
    if flag:
        klass = B0
    if flag:
        klass(1, 2)
    else:
        klass(1)


class Fac:
    def __init__(self, a):
        self.a = a

    @classmethod
    def make(cls):
        return cls(1)

    @classmethod
    def meta(cls):
        return cls.__class__('X', (), {})

    def tt(self):
        return type(type(self))('X', (), {})

    def tc(self):
        return self.__class__.__class__('X', (), {})


Fac.meta()
Fac(1).tt()
Fac(1).tc()


class Late:
    def __init__(self, a):
        pass


Late.__init__ = lambda self: None
Late()


@dataclass
class G(Generic[T]):
    a: T


G[int](1)
G(a=1)


@dataclass
class Repl:
    a: int
    b: int = 0


functools.partial(Repl, 1)()
dataclasses.replace(Repl(1), b=2)
args = [1]
Repl(*args)
Repl(**{'a': 1})


class Base(BaseModel):
    x: int = 0

    def __init__(self, x):
        super().__init__(x=x)


class ChildM(Base):
    y: int = 0


ChildM(1)


class Rooted(BaseModel):
    __root__: int = 0


Rooted(__root__=3)


@attrs.define(kw_only=True)
class AK:
    a: int
    b: int = attrs.field(default=0, kw_only=False)


AK(a=1)


@attr.s(these={'x': attr.ib()}, init=True)
class These:
    pass


These(1)


@attrs.define
class ABase:
    a: int


class AMid(ABase):
    pass


@attrs.define
class AChild(AMid):
    b: int = 0


AChild(1, 2)


@attr.s(auto_attribs=True)
class AInit:
    a: int = attr.ib(init=False, default=2)
    b: int = 0


AInit(1)


@attr.dataclass
class ADc:
    a: int


ADc(1)


# what is still wrong
DB(1, 2, 3)  # OLS01007
Diamond(1, 2, 3, 4, 5)  # OLS01007
IFChild(5, 6)  # OLS01007
KwFalse(1, 2)  # OLS01007
Priv(1, _x=1)  # OLS01008
P2(1, 2, 3)
P3b = namedtuple('P3b', 'x y', defaults=(1,))
P3b(1)
P3b()  # OLS01007
P3b(1, 2, 3)  # OLS01007


def pick_wrong(flag):
    klass = A0
    if flag:
        klass = B0
    klass()  # OLS01007
