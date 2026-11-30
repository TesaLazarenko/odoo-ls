import os
import sys

if sys.platform == "win32":
    def only_windows():
        return 1
elif sys.platform.startswith("linux"):
    def only_linux():
        return 1
else:
    def only_other():
        return 1

if sys.version_info >= (3, 99):
    future = 1
elif sys.version_info >= (3, 0):
    present = 1
else:
    past = 1

startfile = os.startfile
getuid = os.getuid
