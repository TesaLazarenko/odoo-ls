from typing import NewType


class Item:
    def ping(self, a): ...


ItemId = NewType("ItemId", Item)


def use(n: ItemId):
    n.ping()  # OLS01007
