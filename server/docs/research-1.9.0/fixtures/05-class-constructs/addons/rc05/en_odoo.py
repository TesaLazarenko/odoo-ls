from odoo import Command

Command.create({})                  # classmethod of the IntEnum
Command.clear(1)                    # probe: clear() takes no argument -> OLS01007 expected
Command.CREATE.bit_length(1)        # probe: member of an IntEnum is an int -> OLS01007 expected
Command.CREATE == 0
