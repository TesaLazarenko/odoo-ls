from typing import Callable, Optional


def fwd(x: "Item") -> "Item":
    x.need() # OLS01007
    return x


fwd(1).need() # OLS01007, OLS01017


class Holder:
    attr: "Item"

    def use(self, local: "Item" = None):
        self.attr.need() # OLS01007
        local.need() # OLS01007


def unions(x: "Item | None", y: Optional["Item"], z: "Item" | None, w: list["Item"], v: "list[Item]"):
    x.need() # OLS01007
    y.need() # OLS01007
    z.need() # OLS01007
    w[0].need() # OLS01007
    v[0].need() # OLS01007


def unknown(x: "Lator", y: "Lator" | None, z: "not python (", n: "None"):  # OLS01018
    x.need()
    y.need()
    z.need()
    x.upper(1, 2, 3)


def callable_ref() -> Callable[[int], "Item"]: ...


callable_ref()(1).need() # OLS01007


class Item:
    def need(self, a): ...
