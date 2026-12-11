import json


def func():
    pass

func.flag = 5
func.flag

json.custom = "a"
json.custom


class Patcher:
    def start(self):
        json.patched = 1


class Box:
    pass


def fill(box: Box):
    box.size = 1
    json.filled = 1


def use(box: Box):
    return box.size
