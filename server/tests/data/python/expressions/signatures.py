from typing import Any, Callable, Generic, Iterator, NewType, Optional, ParamSpec, Self, TypeAlias, TypedDict, TypeVar, TypeVarTuple, Unpack

T = TypeVar("T")
P = ParamSpec("P")
Ts = TypeVarTuple("Ts")


class Item:
    pass


Explicit: TypeAlias = int | str
Single: TypeAlias = int
Plain = int | str
UserId = NewType("UserId", int)


class Box(Generic[T]):
    def get(self) -> T: ...


class Movie(TypedDict):
    name: str


class Shapes:
    def plain(self) -> list[str]:
        return []

    def nested(self) -> dict[str, list[int]]:
        return {}

    def maybe(self) -> Optional[list[str]]:
        return None

    def union(self) -> int | str | None:
        return None

    def boxed(self) -> Box[int]:
        return Box()

    def callback(self) -> Callable[[int], str]:
        return str

    def returns_none(self) -> None:
        return

    def no_return(self):
        print()

    def plain_none(self):
        return None

    def unknown(self):
        return some_unknown_name()

    def parameters(self, plain: list[str], maybe: Optional[int], either: int | str, bare):
        return 1

    def stars(self, *args: int, **kwargs: Optional[Item]):
        shown_args = args
        shown_kwargs = kwargs
        for one in args:
            looped = one
        looked = kwargs["key"]

    def packed(self, *values: *Ts) -> tuple[*Ts]:
        shown_values = values
        return values

    def forwarded(self, function: Callable[P, int], *args: P.args, **kwargs: P.kwargs) -> int:
        return 1

    def movie(self, **options: Unpack[Movie]):
        return 1

    def endless(self, values: tuple[int, ...]):
        shown_endless = values

    def missing(self) -> Missing:
        return 1

    def missing_text(self) -> "Optional[Missing]":
        return 1

    def abstract(self):
        raise NotImplementedError()

    def aliased(self, explicit: Explicit, single: Single, plain: Plain, uid: UserId, lost: Missing) -> Explicit:
        return 1

    def itself(self, other: Self, *others: Self, **named: Self) -> bool:
        for each in others:
            shown_each = each
        shown_named = named
        return True

    def unpacked(self, *pair: *tuple[int, str]):
        shown_pair = pair
        return pair

    def generate(self):
        count = 1
        yield count

    @staticmethod
    def keywords(**only: int):
        shown_only = only

    def grown(self):
        grown_list: list[int] = []
        grown_list.append(1)

    def calls(self):
        called_maybe = self.maybe()
        called_union = self.union()
        called_packed = self.packed(1, "a")
        called_got = self.boxed().get()
        box = self.boxed()
        box.get()
        self.parameters([], None, 1, 2)


class Overriding(Shapes):
    def parameters(self, plain, maybe, either, bare):
        return 2

    def overriding_calls(self):
        self.parameters(["x"], 0, "a", 3)


    def results(self):
        result_unknown = self.unknown()
        result_none = self.no_return()
        return result_unknown, result_none


def spread(opts={
    "first": 1,  # a comment, with a bracket (
    "second": [
        1,
        2,
    ],
}, *, joined=("a"
              "b"), text="""one
    two""", flat={"x":  1}, long=[
    "aaaaaaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbbbbbb", "cccccccccccccccccccc", "dddddddddddddddddddd",
], last=1 +
        2, smile="😀", after=None) -> dict[
            str, int]:
    pass


spread({}, joined="", last=2)
