from typing import Annotated, Literal


def lit_info():
    return 1


def lit_level(level: Literal["lit_info", "warn"], note: Annotated[str, "lit_info"] = "") -> Literal["lit_info"]:
    return lit_info() and level


LitKind = Literal["lit_info"]
LitT = int
type LitPair[LitT] = tuple[LitT, LitT]


def lit_first(items: list[LitT]) -> LitT:
    return items[0]
