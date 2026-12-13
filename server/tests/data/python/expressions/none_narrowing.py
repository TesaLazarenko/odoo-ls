from __future__ import annotations

from typing import Optional


class Item:
    flag: bool = True

    def run(self) -> int:
        return 1

    def reset(self) -> None:
        pass

    def advance(self) -> Item | None:
        return None


class Sub(Item):
    pass


def maybe() -> Item | None:
    return None


def maybe_mixed() -> Item | int | None:
    return None


def assign_target():
    # the definition of `thing` in case 17
    thing = maybe()
    return thing


# 1: if / else
def case_1():
    thing = maybe()
    if thing is None:
        c1_body = thing
    else:
        c1_else = thing
    return thing


# 2: is not None
def case_2():
    thing = maybe()
    if thing is not None:
        c2_body = thing
    else:
        c2_else = thing
    return thing


# 3: elif
def case_3(number: int):
    thing = maybe()
    if number == 2:
        pass
    elif thing is None:
        c3_body = thing
    else:
        c3_else = thing
    return thing


# 4: the body leaves the flow
def case_4_return():
    thing = maybe()
    if thing is None:
        return
    c4_return = thing
    return c4_return


def case_4_raise():
    thing = maybe()
    if thing is None:
        raise ValueError()
    c4_raise = thing
    return c4_raise


def case_4_continue():
    for _ in range(3):
        thing = maybe()
        if thing is None:
            continue
        c4_continue = thing


def case_4_break():
    while True:
        thing = maybe()
        if thing is None:
            break
        c4_break = thing


# 5: the body assigns
def case_5():
    thing = maybe()
    if thing is None:
        thing = Item()
    c5_after = thing
    return c5_after


# 6: while
def case_6():
    thing = maybe()
    while thing is not None:
        c6_body = thing
        thing = thing.advance()
    c6_after = thing
    return c6_after


# 7: conditional expression
def case_7():
    thing = maybe()
    c7_value = thing if thing is not None else Item()
    c7_run = thing.run() if thing is not None else None
    return c7_value, c7_run


# 8: and / or
def case_8_and():
    thing = maybe()
    if thing is not None and thing.flag:
        c8_and = thing
    return thing


def case_8_or_return():
    thing = maybe()
    other = maybe()
    if thing is None or other is None:
        return
    c8_thing = thing
    c8_other = other
    return c8_thing, c8_other


def case_8_or_isinstance():
    thing = maybe()
    if thing is None or isinstance(thing, Sub):
        c8_isinstance = thing
    return thing


# 9: not
def case_9():
    thing = maybe()
    if not thing is None:
        c9_not_is = thing
    if not (thing is None):
        c9_not_parenthesized = thing
    return thing


# 10: None on the left
def case_10():
    thing = maybe()
    if None is not thing:
        c10_left = thing
    return thing


# 11: assert
def case_11():
    thing = maybe()
    assert thing is not None
    c11_assert = thing
    return c11_assert


# 12: a union with more than None
def case_12():
    mixed = maybe_mixed()
    if mixed is None:
        return
    c12_mixed = mixed
    return c12_mixed


# 13: an Optional parameter
def case_13(thing: Optional[Item] = None):
    if thing is None:
        return
    c13_parameter = thing
    return c13_parameter


# 14: isinstance and None in one condition
def case_14():
    thing = maybe()
    if isinstance(thing, Sub) and thing is not None:
        c14_isinstance_first = thing
    if thing is not None and isinstance(thing, Sub):
        c14_none_first = thing
    if not isinstance(thing, Sub) and thing is not None:
        c14_not_isinstance = thing
    return thing


# 15: attributes
class Holder:
    item: Item | None = None

    def narrowed_after(self):
        if self.item is None:
            return
        c15_after = self.item
        return c15_after

    def call_ends_the_narrowing(self):
        if self.item is not None:
            self.reset()
            c15_call = self.item
            return c15_call

    def reset(self) -> None:
        pass


# 16: guards, not narrowed (the text is what the server shows today)
def case_16_equal():
    thing = maybe()
    if thing == None:  # noqa: E711
        return
    c16_equal = thing
    return c16_equal


def case_16_truthiness():
    thing = maybe()
    if not thing:
        return
    c16_truthiness = thing
    return c16_truthiness


def case_16_default_only(rec=None):
    if rec is None:
        return
    c16_default_only = rec
    return c16_default_only


def case_16_no_none_declared(declared: Item):
    if declared is None:
        return
    c16_no_none_declared = declared
    return c16_no_none_declared


def case_16_only_none():
    only_none = None
    if only_none is not None:
        c16_only_none = only_none
    return only_none


# 17: go to definition after the check
def case_17():
    thing = maybe()
    if thing is None:
        return
    c17_definition = thing
    return c17_definition
