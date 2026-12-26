"""Annotations that say nothing of the type, and `Self` through its module; read by tests/python/test_type_hints_dotted.rs."""
import typing
from typing import ClassVar, Final


class Item:
    size: ClassVar = 1

    def __init__(self):
        self.code: Final = "x"

    def dotted(self) -> typing.Self: ...

    def quoted(self) -> "typing.Self": ...

    def listed(self) -> list[typing.Self]: ...


class Sub(Item):
    pass


NAME: Final = "x"
DOTTED: typing.Final = 5
TYPED: Final[str] = "x"
item = Sub()
s1_dotted = item.dotted()
s1_quoted = item.quoted()
s1_listed = item.listed()
s2_name = NAME
s2_dotted = DOTTED
s2_typed = TYPED
s2_class = Item.size
s2_attribute = item.code
