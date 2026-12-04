//! CPython 3.12.3 docstrings of the `datetime` module, its classes and the
//! methods (generated from the live `_datetime` objects).

pub(super) const MODULE_DOC: &str = "Fast implementation of the datetime type.";
pub(super) const TIMEDELTA_DOC: &str = "Difference between two datetime values.\n\ntimedelta(days=0, seconds=0, microseconds=0, milliseconds=0, minutes=0, hours=0, weeks=0)\n\nAll arguments are optional and default to 0.\nArguments may be integers or floats, and may be positive or negative.";
pub(super) const DATE_DOC: &str = "date(year, month, day) --> date object";
pub(super) const TZINFO_DOC: &str = "Abstract base class for time zone info objects.";
pub(super) const TIMEZONE_DOC: &str = "Fixed offset from UTC implementation of tzinfo.";
pub(super) const TIME_DOC: &str = "time([hour[, minute[, second[, microsecond[, tzinfo]]]]]) --> a time object\n\nAll arguments are optional. tzinfo may be None, or an instance of\na tzinfo subclass. The remaining arguments may be ints.\n";
pub(super) const DATETIME_DOC: &str = "datetime(year, month, day[, hour[, minute[, second[, microsecond[,tzinfo]]]]])\n\nThe year, month and day arguments are required. tzinfo may be None, or an\ninstance of a tzinfo subclass. The remaining arguments may be ints.\n";
pub(super) const ISO_CALENDAR_DATE_DOC: &str = "The result of date.isocalendar() or datetime.isocalendar()\n\nThis object may be accessed either as a tuple of\n  ((year, week, weekday)\nor via the object attributes as named in the above tuple.";
pub(super) const CAPSULE_DOC: &str = "Capsule objects let you wrap a C \"void *\" pointer in a Python\nobject.  They're a way of passing data through the Python interpreter\nwithout creating your own custom type.\n\nCapsules are used for communication between extension modules.\nThey provide a way for an extension module to export a C interface\nto other extension modules, so that extension modules can use the\nPython import mechanism to link to one another.\n";

/// The docstring registered for a native callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    Some(Some(match registry_key {
        "datetime.timedelta.__new__" => {
            "Create and return a new object.  See help(type) for accurate signature."
        }
        "datetime.timedelta.__repr__" => "Return repr(self).",
        "datetime.timedelta.__hash__" => "Return hash(self).",
        "datetime.timedelta.__str__" => "Return str(self).",
        "datetime.timedelta.__getattribute__" => "Return getattr(self, name).",
        "datetime.timedelta.__lt__" => "Return self<value.",
        "datetime.timedelta.__le__" => "Return self<=value.",
        "datetime.timedelta.__eq__" => "Return self==value.",
        "datetime.timedelta.__ne__" => "Return self!=value.",
        "datetime.timedelta.__gt__" => "Return self>value.",
        "datetime.timedelta.__ge__" => "Return self>=value.",
        "datetime.timedelta.__add__" => "Return self+value.",
        "datetime.timedelta.__radd__" => "Return value+self.",
        "datetime.timedelta.__sub__" => "Return self-value.",
        "datetime.timedelta.__rsub__" => "Return value-self.",
        "datetime.timedelta.__mul__" => "Return self*value.",
        "datetime.timedelta.__rmul__" => "Return value*self.",
        "datetime.timedelta.__mod__" => "Return self%value.",
        "datetime.timedelta.__rmod__" => "Return value%self.",
        "datetime.timedelta.__divmod__" => "Return divmod(self, value).",
        "datetime.timedelta.__rdivmod__" => "Return divmod(value, self).",
        "datetime.timedelta.__neg__" => "-self",
        "datetime.timedelta.__pos__" => "+self",
        "datetime.timedelta.__abs__" => "abs(self)",
        "datetime.timedelta.__bool__" => "True if self else False",
        "datetime.timedelta.__floordiv__" => "Return self//value.",
        "datetime.timedelta.__rfloordiv__" => "Return value//self.",
        "datetime.timedelta.__truediv__" => "Return self/value.",
        "datetime.timedelta.__rtruediv__" => "Return value/self.",
        "datetime.timedelta.total_seconds" => "Total seconds in the duration.",
        "datetime.timedelta.__reduce__" => "__reduce__() -> (cls, state)",
        "datetime.date.__new__" => {
            "Create and return a new object.  See help(type) for accurate signature."
        }
        "datetime.date.__repr__" => "Return repr(self).",
        "datetime.date.__hash__" => "Return hash(self).",
        "datetime.date.__str__" => "Return str(self).",
        "datetime.date.__getattribute__" => "Return getattr(self, name).",
        "datetime.date.__lt__" => "Return self<value.",
        "datetime.date.__le__" => "Return self<=value.",
        "datetime.date.__eq__" => "Return self==value.",
        "datetime.date.__ne__" => "Return self!=value.",
        "datetime.date.__gt__" => "Return self>value.",
        "datetime.date.__ge__" => "Return self>=value.",
        "datetime.date.__add__" => "Return self+value.",
        "datetime.date.__radd__" => "Return value+self.",
        "datetime.date.__sub__" => "Return self-value.",
        "datetime.date.__rsub__" => "Return value-self.",
        "datetime.date.fromtimestamp" => {
            "Create a date from a POSIX timestamp.\n\nThe timestamp is a number, e.g. created via time.time(), that is interpreted\nas local time."
        }
        "datetime.date.fromordinal" => {
            "int -> date corresponding to a proleptic Gregorian ordinal."
        }
        "datetime.date.fromisoformat" => {
            "str -> Construct a date from a string in ISO 8601 format."
        }
        "datetime.date.fromisocalendar" => {
            "int, int, int -> Construct a date from the ISO year, week number and weekday.\n\nThis is the inverse of the date.isocalendar() function"
        }
        "datetime.date.today" => {
            "Current date or datetime:  same as self.__class__.fromtimestamp(time.time())."
        }
        "datetime.date.ctime" => "Return ctime() style string.",
        "datetime.date.strftime" => "format -> strftime() style string.",
        "datetime.date.__format__" => "Formats self with strftime.",
        "datetime.date.timetuple" => "Return time tuple, compatible with time.localtime().",
        "datetime.date.isocalendar" => {
            "Return a named tuple containing ISO year, week number, and weekday."
        }
        "datetime.date.isoformat" => "Return string in ISO 8601 format, YYYY-MM-DD.",
        "datetime.date.isoweekday" => {
            "Return the day of the week represented by the date.\nMonday == 1 ... Sunday == 7"
        }
        "datetime.date.toordinal" => {
            "Return proleptic Gregorian ordinal.  January 1 of year 1 is day 1."
        }
        "datetime.date.weekday" => {
            "Return the day of the week represented by the date.\nMonday == 0 ... Sunday == 6"
        }
        "datetime.date.replace" => "Return date with new specified fields.",
        "datetime.date.__reduce__" => "__reduce__() -> (cls, state)",
        "datetime.tzinfo.__new__" => {
            "Create and return a new object.  See help(type) for accurate signature."
        }
        "datetime.tzinfo.__getattribute__" => "Return getattr(self, name).",
        "datetime.tzinfo.tzname" => "datetime -> string name of time zone.",
        "datetime.tzinfo.utcoffset" => {
            "datetime -> timedelta showing offset from UTC, negative values indicating West of UTC"
        }
        "datetime.tzinfo.dst" => "datetime -> DST offset as timedelta positive east of UTC.",
        "datetime.tzinfo.fromutc" => "datetime in UTC -> datetime in local time.",
        "datetime.tzinfo.__reduce__" => "-> (cls, state)",
        "datetime.timezone.__new__" => {
            "Create and return a new object.  See help(type) for accurate signature."
        }
        "datetime.timezone.__repr__" => "Return repr(self).",
        "datetime.timezone.__hash__" => "Return hash(self).",
        "datetime.timezone.__str__" => "Return str(self).",
        "datetime.timezone.__lt__" => "Return self<value.",
        "datetime.timezone.__le__" => "Return self<=value.",
        "datetime.timezone.__eq__" => "Return self==value.",
        "datetime.timezone.__ne__" => "Return self!=value.",
        "datetime.timezone.__gt__" => "Return self>value.",
        "datetime.timezone.__ge__" => "Return self>=value.",
        "datetime.timezone.tzname" => {
            "If name is specified when timezone is created, returns the name.  Otherwise returns offset as 'UTC(+|-)HH:MM'."
        }
        "datetime.timezone.utcoffset" => "Return fixed offset.",
        "datetime.timezone.dst" => "Return None.",
        "datetime.timezone.fromutc" => "datetime in UTC -> datetime in local time.",
        "datetime.timezone.__getinitargs__" => "pickle support",
        "datetime.time.__new__" => {
            "Create and return a new object.  See help(type) for accurate signature."
        }
        "datetime.time.__repr__" => "Return repr(self).",
        "datetime.time.__hash__" => "Return hash(self).",
        "datetime.time.__str__" => "Return str(self).",
        "datetime.time.__getattribute__" => "Return getattr(self, name).",
        "datetime.time.__lt__" => "Return self<value.",
        "datetime.time.__le__" => "Return self<=value.",
        "datetime.time.__eq__" => "Return self==value.",
        "datetime.time.__ne__" => "Return self!=value.",
        "datetime.time.__gt__" => "Return self>value.",
        "datetime.time.__ge__" => "Return self>=value.",
        "datetime.time.isoformat" => {
            "Return string in ISO 8601 format, [HH[:MM[:SS[.mmm[uuu]]]]][+HH:MM].\n\nThe optional argument timespec specifies the number of additional terms\nof the time to include. Valid options are 'auto', 'hours', 'minutes',\n'seconds', 'milliseconds' and 'microseconds'.\n"
        }
        "datetime.time.strftime" => "format -> strftime() style string.",
        "datetime.time.__format__" => "Formats self with strftime.",
        "datetime.time.utcoffset" => "Return self.tzinfo.utcoffset(self).",
        "datetime.time.tzname" => "Return self.tzinfo.tzname(self).",
        "datetime.time.dst" => "Return self.tzinfo.dst(self).",
        "datetime.time.replace" => "Return time with new specified fields.",
        "datetime.time.fromisoformat" => "string -> time from a string in ISO 8601 format",
        "datetime.time.__reduce_ex__" => "__reduce_ex__(proto) -> (cls, state)",
        "datetime.time.__reduce__" => "__reduce__() -> (cls, state)",
        "datetime.datetime.__new__" => {
            "Create and return a new object.  See help(type) for accurate signature."
        }
        "datetime.datetime.__repr__" => "Return repr(self).",
        "datetime.datetime.__hash__" => "Return hash(self).",
        "datetime.datetime.__str__" => "Return str(self).",
        "datetime.datetime.__getattribute__" => "Return getattr(self, name).",
        "datetime.datetime.__lt__" => "Return self<value.",
        "datetime.datetime.__le__" => "Return self<=value.",
        "datetime.datetime.__eq__" => "Return self==value.",
        "datetime.datetime.__ne__" => "Return self!=value.",
        "datetime.datetime.__gt__" => "Return self>value.",
        "datetime.datetime.__ge__" => "Return self>=value.",
        "datetime.datetime.__add__" => "Return self+value.",
        "datetime.datetime.__radd__" => "Return value+self.",
        "datetime.datetime.__sub__" => "Return self-value.",
        "datetime.datetime.__rsub__" => "Return value-self.",
        "datetime.datetime.now" => {
            "Returns new datetime object representing current time local to tz.\n\n  tz\n    Timezone object.\n\nIf no tz is specified, uses local timezone."
        }
        "datetime.datetime.utcnow" => "Return a new datetime representing UTC day and time.",
        "datetime.datetime.fromtimestamp" => {
            "timestamp[, tz] -> tz's local time from POSIX timestamp."
        }
        "datetime.datetime.utcfromtimestamp" => {
            "Construct a naive UTC datetime from a POSIX timestamp."
        }
        "datetime.datetime.strptime" => {
            "string, format -> new datetime parsed from a string (like time.strptime())."
        }
        "datetime.datetime.combine" => "date, time -> datetime with same date and time fields",
        "datetime.datetime.fromisoformat" => {
            "string -> datetime from a string in most ISO 8601 formats"
        }
        "datetime.datetime.date" => "Return date object with same year, month and day.",
        "datetime.datetime.time" => "Return time object with same time but with tzinfo=None.",
        "datetime.datetime.timetz" => "Return time object with same time and tzinfo.",
        "datetime.datetime.ctime" => "Return ctime() style string.",
        "datetime.datetime.timetuple" => "Return time tuple, compatible with time.localtime().",
        "datetime.datetime.timestamp" => "Return POSIX timestamp as float.",
        "datetime.datetime.utctimetuple" => {
            "Return UTC time tuple, compatible with time.localtime()."
        }
        "datetime.datetime.isoformat" => {
            "[sep] -> string in ISO 8601 format, YYYY-MM-DDT[HH[:MM[:SS[.mmm[uuu]]]]][+HH:MM].\nsep is used to separate the year from the time, and defaults to 'T'.\nThe optional argument timespec specifies the number of additional terms\nof the time to include. Valid options are 'auto', 'hours', 'minutes',\n'seconds', 'milliseconds' and 'microseconds'.\n"
        }
        "datetime.datetime.utcoffset" => "Return self.tzinfo.utcoffset(self).",
        "datetime.datetime.tzname" => "Return self.tzinfo.tzname(self).",
        "datetime.datetime.dst" => "Return self.tzinfo.dst(self).",
        "datetime.datetime.replace" => "Return datetime with new specified fields.",
        "datetime.datetime.astimezone" => "tz -> convert to local time in new timezone tz\n",
        "datetime.datetime.__reduce_ex__" => "__reduce_ex__(proto) -> (cls, state)",
        "datetime.datetime.__reduce__" => "__reduce__() -> (cls, state)",
        "datetime.IsoCalendarDate.__new__" => {
            "Create and return a new object.  See help(type) for accurate signature."
        }
        "datetime.IsoCalendarDate.__repr__" => "Return repr(self).",
        "datetime.IsoCalendarDate.__reduce__" => "__reduce__() -> (cls, state)",
        _ => return None,
    }))
}
