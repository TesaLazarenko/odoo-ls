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
