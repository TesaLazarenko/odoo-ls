# `cls()`, `type(self)()`, `self.__class__()` and `type(x)`: the class of a value, and an instance constructed from it.
from typing import Any


class Item:
    def __init__(self, amount: int = 0) -> None:
        self.amount = amount

    @classmethod
    def make(cls):
        made = cls(1)
        return made

    @classmethod
    def self_class(cls):
        return cls.__class__

    def copied(self):
        by_type = type(self)(2)
        by_class = self.__class__(3)
        return by_type, by_class

    def class_of_self(self):
        return self.__class__


def class_of_value(value: int):
    kind = type(value)
    constructed = kind()
    return kind, constructed


def unknown_class(value: Any):
    kind = type(value)
    return kind
