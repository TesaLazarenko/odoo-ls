Integer = 5

class Test(Integer):
    pass

class Test2(Test):
    pass

import importlib
mod = importlib.import_module('some_module_' + str(Integer))
Unknown = mod.Probe

class Test3(Unknown):
    pass
