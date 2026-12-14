# types-r10 T9: plain assignments of other names between a narrowing and its use keep the narrowing
def keeps(w: int | str | None, other, third):
    if isinstance(w, int):
        other = 1
        other = "s"
        third = other
        other = third
        shown_narrowed = w
    shown_after = w
    return other, shown_narrowed, shown_after


def reset(w: int | str | None, other):
    if isinstance(w, int):
        other = 1
        w = "s"
        other = 2
        shown_reset = w
    return shown_reset, other


def none_check(w: int | None, other):
    if w is None:
        return
    other = 1
    other = 2
    shown_not_none = w
    return shown_not_none, other
