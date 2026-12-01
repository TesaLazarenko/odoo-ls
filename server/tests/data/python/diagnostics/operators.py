from collections.abc import Buffer
from typing import Self


class Vec:
    def __add__(self, other) -> Self: ...
    def __or__(self, other) -> "Vec": ...
    def norm(self, a): ...


class Other:
    def norm(self, a, b): ...


def operators(a: Vec, b: Vec, s: str):
    (a + b).norm() # OLS01007
    (a | b).norm() # OLS01007
    (a + b).norm(1)
    (s + "x").encode(1, 2, 3) # OLS01007
    ("%s" % s).encode(1, 2, 3) # OLS01007
    (1 + 2).bit_length(1) # OLS01007


def excluded(x: Vec | Other):
    if isinstance(x, Other):
        return None
    x.norm() # OLS01007
    x.norm(1)


def excluded_else(x: Vec | Other):
    if isinstance(x, Vec):
        return x.norm(1)
    else:
        return x.norm(1) # OLS01007


def chained(x):
    if isinstance(x, str):
        x = x.encode()
    if isinstance(x, bytes):
        x = Vec()
    x.norm(1)


# a protocol is checked structurally: `bytes` is a `Buffer` (`__buffer__`)
def through_protocol(x):
    if isinstance(x, str):
        x = x.encode()
    if isinstance(x, Buffer):
        x = Vec()
    x.norm(1, 2) # OLS01007
