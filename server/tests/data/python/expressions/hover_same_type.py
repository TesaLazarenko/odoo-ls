class Holder1:
    class Pet:
        """Doc A"""


class Holder2:
    class Pet:
        """Doc B"""


class Other:
    """Doc C"""


def f(n):
    x = Holder1.Pet() if n == 1 else Holder2.Pet() if n == 2 else Other()
    return x


def a(v: int) -> int:
    """Doc of a"""
    return v


def b(v: int) -> int:
    return v


def h(c):
    g = a if c else b
    return g
