import typing
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    class Item:
        def need(self, a): ...


def opt(x) -> Item | None: ...


def plain(x: Item):
    x.need() # OLS01007
    opt(x).need() # OLS01007
    opt(x).need(1)



if typing.TYPE_CHECKING:
    from typing import Iterator
    Later = Item


def through_attribute(x: Later) -> Iterator[Later] | None:
    x.need() # OLS01007

