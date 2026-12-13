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
