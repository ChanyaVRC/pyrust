// Docstrings of CPython 3.12.3's `Lib/calendar.py` (module and classes).

pub(super) const MODULE_DOC: &str = "Calendar printing functions\n\nNote when comparing these calendars to the ones printed by cal(1): By\ndefault, these calendars have Monday as the first day of the week, and\nSunday as the last (the European convention). Use setfirstweekday() to\nset the first day of the week (0=Monday, 6=Sunday).";
pub(super) const CALENDAR_DOC: &str = "\n    Base calendar class. This class doesn't do any formatting. It simply\n    provides data to subclasses.\n    ";
pub(super) const TEXTCALENDAR_DOC: &str = "\n    Subclass of Calendar that outputs a calendar as a simple plain text\n    similar to the UNIX program cal.\n    ";
pub(super) const HTMLCALENDAR_DOC: &str = "\n    This calendar returns complete HTML pages.\n    ";
pub(super) const LOCALETEXTCALENDAR_DOC: &str = "\n    This class can be passed a locale name in the constructor and will return\n    month and weekday names in the specified locale.\n    ";
pub(super) const LOCALEHTMLCALENDAR_DOC: &str = "\n    This class can be passed a locale name in the constructor and will return\n    month and weekday names in the specified locale.\n    ";
