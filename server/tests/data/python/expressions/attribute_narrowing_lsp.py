class Animal: ...


class Dog(Animal):
    def bark(self): ...


class Box:
    def __init__(self, content: Dog | str):
        self.content = content

    def use_own(self):
        if isinstance(self.content, Dog):
            self.content.bark()
            return self.content
        return self.content


def use(box: Box, other):
    if isinstance(box.content, Dog):
        box.content.bark()
        return box.content
    other = box
    return box.content


lid = Box("")
assert isinstance(lid.content, Dog)
lid.content
