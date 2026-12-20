class ModuleBound:
    pass


class ScopeBound:
    pass


class ClosureBound:
    pass


class OuterBound:
    pass


class BoundScope:
    Bound = OuterBound

    class Inner[T: Bound]:
        Bound = ScopeBound

    type Local[T: Bound] = list[T]


def make_scopes():
    LocalBound = ClosureBound

    class Generic[T: LocalBound]:
        LocalBound = ModuleBound

    type Alias[T: LocalBound] = list[T]

    return Generic, Alias
