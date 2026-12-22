from typing import Literal, overload


class Item:
    def ping(self, a): ...


@overload
def two(a: int) -> Item: ...
@overload
def two(a: str) -> Item: ...
def two(a): ...


def f():
    two(1, 2, 3)  # OLS01007
    two()  # OLS01007
    two(1).ping()  # OLS01007


@overload
def opener(mode: Literal["r"]) -> str: ...
@overload
def opener(mode: Literal["rb"]) -> bytes: ...
def opener(mode): ...


def lits():
    opener("rb").decode(1, 2, 3, 4)  # OLS01007
    opener("r").decode()
    with open("f", "rb") as fh:
        fh.read().decode(1, 2, 3, 4)  # OLS01007
    with open("f") as fh2:
        fh2.read().decode()
