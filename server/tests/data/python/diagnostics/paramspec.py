from typing import Callable, Concatenate, ParamSpec, TypeVar


class Item:
    def ping(self, a): ...


P = ParamSpec("P")
R = TypeVar("R")


def with_cr(f: Callable[Concatenate[int, P], R]) -> Callable[P, R]:
    def inner(*args: P.args, **kwargs: P.kwargs) -> R:
        return f(1, *args, **kwargs)
    return inner


@with_cr
def g(cr, a, b) -> Item:
    return Item()


def needs_ctx(f: Callable[P, R]) -> Callable[Concatenate[int, P], R]:
    def inner(ctx: int, *args: P.args, **kwargs: P.kwargs) -> R:
        return f(*args, **kwargs)
    return inner


@needs_ctx
def h(a) -> Item:
    return Item()


def use():
    g(1, 2)
    g(1, 2).ping()  # OLS01007
    g(1)  # OLS01007
    h(1, 2)
    h(1, 2).ping()  # OLS01007
    h(1)  # OLS01007
