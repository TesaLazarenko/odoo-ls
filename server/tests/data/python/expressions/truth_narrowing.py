from __future__ import annotations

from typing import Literal


class Item:
    flag: bool = True

    def run(self) -> int:
        return 1

    def advance(self) -> Item | None:
        return None


class Sub(Item):
    pass


def maybe() -> Item | None:
    return None


def item_or_bool() -> Item | bool:
    return False


def item_or_false() -> Item | Literal[False]:
    return False


def id_or_false(found):
    if found:
        return 5
    return False


def true_or_false(found):
    if found:
        return True
    return False


def id_true_or_false(found):
    if found == 1:
        return False
    if found == 2:
        return True
    return 5


def local_or_false(found):
    result = False
    if found:
        result = Item()
    return result


def pair(found) -> tuple[str, int] | tuple[Literal[False], Literal[False]]:
    return (False, False)


def item_of_pair(found):
    return pair(found)[1]


def flagged_pair(found):
    if found:
        return (False, 1)
    return (True, 2)


# 1: if / elif / else, and after
def case_1(number: int):
    thing = maybe()
    if thing:
        t1_body = thing
    else:
        t1_else = thing
    t1_after = thing
    if number == 2:
        pass
    elif thing:
        t1_elif = thing
    return t1_body, t1_else, t1_after, t1_elif


# 2: the body leaves the flow
def case_2_return():
    thing = maybe()
    if not thing:
        t2_not_body = thing
        return t2_not_body
    t2_return = thing
    return t2_return


def case_2_continue():
    for _ in range(3):
        thing = maybe()
        if not thing:
            continue
        t2_continue = thing


def case_2_assert():
    thing = maybe()
    assert thing
    t2_assert = thing
    return t2_assert


def case_2_else():
    thing = maybe()
    if not thing:
        pass
    else:
        t2_not_else = thing
    return thing


# 3: a name that the condition binds
def case_3():
    if found := maybe():
        t3_body = found
    else:
        t3_else = found
    t3_after = found
    return t3_body, t3_else, t3_after


def case_3_while():
    while found := maybe():
        t3_while = found


def case_3_not():
    if not (found := maybe()):
        return
    t3_not = found
    return t3_not


def case_3_is_not_none():
    if (found := maybe()) is not None:
        t3_not_none = found
    if isinstance(found := maybe(), Sub):
        t3_isinstance = found


def case_3_rebound():
    found = 5
    if (found := maybe()) and found.flag:
        t3_rebound = found
    if (other := maybe()) and other:
        t3_twice = other


def case_3_conditional():
    found = 5
    t3_conditional = found if (found := maybe()) else Item()
    return t3_conditional


# 4: and / or / not, a conditional expression
def case_4():
    thing = maybe()
    other = maybe()
    t4_and = thing and thing.flag
    t4_or = not thing or thing.run()
    t4_conditional = thing if thing else Item()
    if thing and other:
        t4_first = thing
        t4_second = other
    if not thing or not other:
        return
    t4_after = thing
    t4_after_other = other
    return t4_and, t4_or, t4_conditional, t4_first, t4_second, t4_after, t4_after_other


def case_4_or_body():
    thing = maybe()
    if thing or thing is None:
        t4_or_body = thing
    if not not thing:
        t4_not_not = thing


# 5: the literal False
def case_5(found):
    annotated = item_or_false()
    number = id_or_false(found)
    local = local_or_false(found)
    indexed = item_of_pair(found)
    ternary = 5 if found else False
    either = found.number or False
    t5_before = number
    if annotated and number and local and indexed and ternary:
        t5_annotated = annotated
        t5_number = number
        t5_local = local
        t5_indexed = indexed
        t5_ternary = ternary
    if not number:
        return
    t5_after = number
    return either


# 6: a `bool` that may be True stays
def case_6(found):
    declared = item_or_bool()
    both = true_or_false(found)
    third = id_true_or_false(found)
    flag = False
    if found:
        flag = True
    only_false = False
    pair_flag, pair_number = flagged_pair(found)
    ternary = True if found else False
    if declared and both and third and flag and only_false and pair_flag and ternary:
        t6_declared = declared
        t6_both = both
        t6_third = third
        t6_flag = flag
        t6_only_false = only_false
        t6_pair_flag = pair_flag
        t6_pair_number = pair_number
        t6_ternary = ternary


# 7: with isinstance
def case_7():
    thing = maybe()
    if isinstance(thing, Sub) and thing:
        t7_isinstance_first = thing
    if thing and isinstance(thing, Sub):
        t7_truth_first = thing
    if thing and not isinstance(thing, Sub):
        t7_not_isinstance = thing


# 8: a value of an unknown type stays unknown, a default says nothing of the argument
def case_8(found, given=None, flag=False):
    thing = None
    if found:
        thing = found.anything()
    if thing:
        t8_unknown = thing
    if given:
        t8_default = given
    if flag:
        t8_default_flag = flag


# 9: an attribute is not narrowed
class Holder:
    item: Item | None = None

    def body(self):
        if self.item:
            t9_attribute = self.item
            return t9_attribute


# 10: go to definition
def case_10():
    thing = maybe()
    if not thing:
        return
    t10_definition = thing
    return t10_definition


def case_11(flag, text: str | None, data=None):
    if flag:
        data = b"1"
    if text:
        t11_text = text[0]
    if data:
        t11_data = data[0]
        t11_slice = data[1:]
    if data is not None:
        t11_not_none = data[0]


class Box:
    def __init__(self):
        self.label = None

    def fill(self):
        self.label = "a"


def case_12(flag, box: Box):
    thing = maybe()
    if not (thing and flag):
        return
    t12_and = thing
    other = maybe()
    if not (other is not None and flag):
        return
    t12_not_none = other
    label = box.label
    t12_before = label
    if label:
        t12_label = label


def case_13():
    thing = maybe()
    if thing:
        pass
    t13_after = thing
    values = [
        thing.flag if thing else 0,
        thing.flag if thing else 1,
        thing.flag if thing else 2,
        thing.flag if thing else 3,
        thing.flag if thing else 4,
        thing.flag if thing else 5,
        thing.flag if thing else 6,
        thing.flag if thing else 7,
        thing.flag if thing else 8,
        thing.flag if thing else 9,
        thing.flag if thing else 10,
        thing.flag if thing else 11,
        thing.flag if thing is not None else 0,
        thing.flag if thing is not None else 1,
        thing.flag if thing is not None else 2,
        thing.flag if thing is not None else 3,
        thing.flag if thing is not None else 4,
        thing.flag if thing is not None else 5,
        thing.flag if thing is not None else 6,
        thing.flag if thing is not None else 7,
        thing.flag if thing is not None else 8,
        thing.flag if thing is not None else 9,
        thing.flag if thing is not None else 10,
        thing.flag if thing is not None else 11,
    ]
    if thing:
        t13_many = thing
    return values


def case_14(rows, flag=False, given=None):
    options = {"dry_run": False, "limit": 80}
    options.update(rows)
    dry_run = options["dry_run"]
    if dry_run:
        t14_dict = dry_run
    got = options.get("dry_run")
    if got:
        t14_get = got
    for value in options.values():
        if value:
            t14_loop = value
    states = [(False, 1), (False, 2)]
    states.append(rows)
    state = states[0][0] if rows else "a"
    if state:
        t14_list = state
    if given:
        flag = 5
    if flag:
        t14_parameter = flag
    fixed = (False, 1)
    item = fixed[0] if rows else "a"
    if item:
        t14_tuple = item
    for t14_same in (False, True):
        t14_item = t14_same


def case_15(rows):
    thing = maybe()
    if thing:
        pass
    thing.flag
    if thing is not None:
        pass
    thing.flag
    if rows:
        text = "a"
    else:
        text = "b"
    text.upper()
