from __future__ import annotations

from typing import TYPE_CHECKING


if TYPE_CHECKING:
    class FutureItem:
        pass


def annotations_are_lazy(value: FutureItem) -> list[FutureItem]:
    local: FutureItem
    return []


type FutureAlias = FutureItem


def runtime_use():
    return FutureItem()  # OLS01012
