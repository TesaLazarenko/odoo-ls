"""`a + b` is what the method that runs gives: that of `a` when it accepts `b`, else the reflected one of `b`."""
from datetime import date, datetime, timedelta
from dateutil.relativedelta import relativedelta
from typing import Any, Self, TypeVar

T = TypeVar("T")


class A:
    def go(self, a): ...


class B:
    def go(self, a, b): ...


class Three:
    def go(self, a, b, c): ...


# the same type assigned and inline, of the overload the right operand fits
def lists(a: list[A], b: list[B], other, d: dict[str, A], e: dict[str, B]):
    c = a + b
    c[-1].go(1, 2)
    (a + b)[-1].go(1, 2)
    for i in a + b:
        i.go(1, 2)
    same = a + a
    same[0].go(1, 2) # OLS01007
    (a + a)[0].go(1, 2) # OLS01007
    m = d | e
    m["x"].go(1, 2)
    u = a + other
    u[0].go(1, 2)
    v = [A()] + other
    v[0].go(1, 2)
    w = a + []
    w[0].go(1, 2)
    x = [] + b
    x[0].go(1)


def literals(other):
    (2 * timedelta(1)).total_seconds(1) # OLS01007
    (2 * timedelta(1)).bit_length(1) # OLS01013
    n = 3
    (n * timedelta(1)).total_seconds(1) # OLS01007
    (2 * [1]).index(1, 2, 3, 4) # OLS01007
    (1 + 2.5).is_integer(1) # OLS01007
    (1 + 2).bit_length(1) # OLS01007
    (1 + other).bit_length(1)
    ("a" + "b").encode(1, 2, 3) # OLS01007
    ("a" + other).encode(1, 2, 3)
    ("%s" % other).encode(1, 2, 3) # OLS01007
    ("a" * 2).encode(1, 2, 3) # OLS01007
    (2 ** other).bit_length(1)
    (2 ** -1).bit_length(1)


def dates(d: date, dt: datetime, ctx: dict[str, Any], rec):
    (d + relativedelta(hours=1)).replace(hour=3)
    (relativedelta(hours=1) + d).replace(hour=3)
    (d - relativedelta(hours=1)).replace(hour=3)
    (date.today() + relativedelta(hours=1)).replace(hour=3)
    (date.today() + ctx["delta"]).replace(hour=1)
    (d + rec.delta).replace(hour=1)
    (d + timedelta(1)).replace(hour=3) # OLS01008
    (timedelta(1) + d).replace(hour=3) # OLS01008
    (dt + relativedelta(hours=1)).replace(hour=3)
    (dt + relativedelta(hours=1)).replace(hours=3) # OLS01008
    (dt + timedelta(1)).replace(hours=3) # OLS01008
    (dt - dt).total_seconds(1) # OLS01007
    (d - d).total_seconds(1) # OLS01007
    (dt - timedelta(1)).replace(hours=3) # OLS01008


# the reflected method
class Vec:
    def __add__(self, other):
        if isinstance(other, Vec):
            return A()
        return NotImplemented


class Mat:
    def __radd__(self, other):
        return B()


class Num:
    def __add__(self, other: int) -> A: ...


class Lst:
    def __radd__(self, other: Num) -> B: ...


class Pt:
    def __add__(self, other: Self) -> A: ...


class Mt:
    def __radd__(self, other: Pt) -> B: ...


class Base:
    def __add__(self, other):
        return A()

    def __radd__(self, other):
        return Three()


class Sub(Base):
    def __radd__(self, other):
        return B()


class Plain(Base): ...


class Generic:
    def __add__(self, other: T) -> T: ...


class Either:
    def __add__(self, other: int) -> A: ...
    def __radd__(self, other: int) -> B: ...


def reflected(unknown, either: A | Vec, opt: Num | None, i: int):
    (Vec() + Mat()).go(1, 2)
    (Vec() + Mat()).go(1)
    (Vec() + Vec()).go(1, 2) # OLS01007
    (Vec() + unknown).go(1, 2)
    (Vec() + 1).go(1, 2)
    (Num() + Lst()).go(1, 2)
    (Num() + Lst()).go(1) # OLS01007
    (Num() + 1).go(1, 2) # OLS01007
    (Num() + "x").go(1, 2)
    (Pt() + Mt()).go(1) # OLS01007
    (Pt() + Mt()).go(1, 2)
    (Pt() + Pt()).go(1, 2) # OLS01007
    (Base() + Sub()).go(1) # OLS01007
    (Base() + Sub()).go(1, 2)
    (Base() + Plain()).go(1, 2)
    (Sub() + Base()).go(1, 2)
    (Generic() + B()).go(1) # OLS01007
    (Generic() + B()).go(1, 2)
    g = Generic() + B()
    g.go(1) # OLS01007
    (1 + Either()).go(1) # OLS01007
    (Either() + 1).go(1, 2) # OLS01007
    (either + Vec()).go(1, 2)
    (opt + 1).go(1, 2) # OLS01007
    (opt + "x").go(1, 2)


# one of several results
def unions(x: int | str, y: A | B):
    (Num() + (1 if y else 2)).go(1, 2) # OLS01007
    (Num() + x).go(1, 2)


def default(n=0, m=1.5):
    (n + 1).bit_length(1)
    (1 + n).bit_length(1)
