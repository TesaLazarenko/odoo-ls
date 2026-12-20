# `TYPE_CHECKING` from a try/except ImportError fallback is still `typing.TYPE_CHECKING` when the import works.
try:
    from typing import TYPE_CHECKING
except ImportError:
    TYPE_CHECKING = False


if TYPE_CHECKING:
    class FallbackItem:
        pass


def use_fallback():
    return FallbackItem()  # OLS01012


if not TYPE_CHECKING:
    RuntimeValue = object
elif True:
    class ElifItem:
        pass


def use_elif():
    return ElifItem()  # OLS01012
