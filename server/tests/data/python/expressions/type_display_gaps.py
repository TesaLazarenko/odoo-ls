from collections import OrderedDict
from typing import Callable, ParamSpec, Self, TypeVar

P = ParamSpec("P")
R = TypeVar("R")


class Item:
    pass


def missing_result() -> Missing:
    return 1


class Gaps:
    # C1: a positional parameter annotated `Self`
    def positional_self(self, other: Self) -> bool:
        shown_other = other
        return shown_other is other

    # C1: a keyword-only parameter annotated `Self`
    def kw_self(self, *, other: Self) -> bool:
        shown_kw_other = other
        return shown_kw_other is other

    # C2: a parameter annotated `type[X]`
    def class_param(self, kind: type[Item]):
        shown_kind = kind
        return shown_kind

    # C3: results of an abstract method and of a `-> Missing` function
    def abstract(self):
        raise NotImplementedError()

    def uses_abstract(self):
        from_abstract = self.abstract()
        from_missing = missing_result()
        return from_abstract, from_missing

    # C3 guard: a body that only may raise (the last statement is an `if`) still gives `None`
    def ends_in_if(self, condition):
        if condition:
            raise ValueError()

    def uses_ends_in_if(self, condition):
        from_ends_in_if = self.ends_in_if(condition)
        return from_ends_in_if

    # C4: a ParamSpec in a Callable
    def wraps(self, function: Callable[P, R]) -> Callable[P, R]:
        shown_function = function
        return shown_function

    # C5: narrowing after `if x is None: return`
    def maybe(self) -> Item | None:
        return None

    def narrowed(self):
        before = self.maybe()
        if before is None:
            return
        after = before
        return after


# C2 guards: a class name in a base list (a local and an imported one) keeps its hover text
class Derived(Gaps, OrderedDict):
    pass


# T2 (types-r10): `type[...]` of a class object inside signatures, unions and containers
def sig_kinds(kinds: list[type[Item]]) -> type[Item]:
    return kinds[0]


def sig_union(chosen: type[Item] | None) -> type[Item] | None:
    return chosen


def sig_dict(mapping: dict[str, type[Item]]) -> dict[str, type[Item]]:
    return mapping


def sig_tuple(pair: tuple[type[Item], int]) -> tuple[type[Item], int]:
    return pair


def sig_callable(handler: Callable[[int, type[Item]], type[Item]]) -> Callable[[int, type[Item]], type[Item]]:
    return handler


def wrap_list(value: R) -> list[R]:
    return [value]


# a class object passed for a type variable is a class object in the result; an instance stays an instance
shown_wrapped_class = wrap_list(Item)
shown_wrapped_instance = wrap_list(Item())
