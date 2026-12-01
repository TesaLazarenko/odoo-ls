import os

from .p_limits import Item


def pairs() -> list[tuple[str, Item]]: ...


def f(p: str):
    for i, (k, x) in enumerate(pairs()):
        x.ping()                        # nested for-unpack
    for k2, x2 in pairs():
        x2.ping()                       # for-unpack of tuple items
    head, tail = os.path.split(p)
    tail.encode(1, 2, 3, 4)             # tuple[str, str] unpack
    key, val = p.split("=", 1)
    val.encode(1, 2, 3, 4)              # list[str] unpack
    a, b, c = p.partition("=")
    c.encode(1, 2, 3, 4)
    os.path.split(p)[1].encode(1, 2, 3, 4)
    p.split("=")[0].encode(1, 2, 3, 4)
