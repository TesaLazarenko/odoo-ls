# `TYPE_CHECKING` assigned at run time is not `typing.TYPE_CHECKING`.
from typing import TYPE_CHECKING as TC

TYPE_CHECKING = True

if TYPE_CHECKING:
    class Item:
        pass

value = Item()


if TC:
    class TypingItem:
        pass


def use_typing_item():
    return TypingItem()  # OLS01012
