def to_str(a):
    return "x"


def to_int(a, b):
    return 1


cond = input()
if cond:
    func = to_str
else:
    func = to_int
one = func(1)
two = func(1, 2)
both = func(*cond)


class WithProperty:
    @property
    def kind(self) -> int:
        return 1

    @kind.setter
    def kind(self, value) -> None:
        pass


prop_value = WithProperty().kind
