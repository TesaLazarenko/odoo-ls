# Between sql_text_base.py and sql_text_edited.py, for an edit of tests/diagnostics/sql_text.rs.
from .sql_text_base import SqlBaseController


class SqlMiddleController(SqlBaseController):

    def other(self):
        return ""
