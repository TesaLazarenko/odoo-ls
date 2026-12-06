class Shape:
    size = 1

    def __init__(self, width):
        self.width = width

    def area(self):
        return 0


class Square(Shape):
    pass


class Round(Shape):
    def area(self):
        return 3


class Rounded(Square, Round):
    def area(self):
        return 2


class Tile(Rounded):
    pass


class Custom(Shape):
    def __init__(self, depth):
        self.depth = depth


class CustomTile(Custom):
    pass


class Unrelated:
    def area(self):
        return 9


Tile(width=1)
Custom(depth=2)
CustomTile(depth=3)

match Tile(width=4):
    case Tile(size=1):
        pass
    case Square(size=2):
        pass
    case Unrelated(size=3):
        pass
