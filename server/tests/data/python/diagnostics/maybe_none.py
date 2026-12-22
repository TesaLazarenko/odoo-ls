import re
from typing import Any
from _typeshed import MaybeNone


def maybe_str(value: str) -> str | MaybeNone:
    return value


def text_of_pattern(value: str):
    tainted = maybe_str(value)
    tainted.strip(1, 2)  # OLS01007


def match_group(value: str):
    found = re.match("a", value)
    found.group(1).strip(1, 2)  # OLS01007


def real_any(value: Any):
    value.strip(1, 2)
