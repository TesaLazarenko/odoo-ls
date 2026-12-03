class Other:
    def two(self): ...


class Plus:
    def __add__(self, other: "Plus") -> Other: ...


VALUE = Plus()
VALUE += Plus()
VALUE.two()


def use(flag):
    total = Plus()
    if flag:
        total += Plus()
        total.two()
    for _ in range(2):
        total += total
    return lambda: total


def counted():
    global VALUE
    VALUE += Plus()
    return VALUE


def many(flag):
    many_ifs = Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    if flag:
        many_ifs += Plus()
    return many_ifs
