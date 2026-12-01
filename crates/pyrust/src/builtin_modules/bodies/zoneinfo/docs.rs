//! Docstrings for the native `zoneinfo` module (CPython 3.12.3 parity).

pub(super) const MODULE_DOC: &str = "IANA time zone support (PEP 615).";

pub(super) const ZONEINFO_DOC: &str =
    "Concrete datetime.tzinfo implementation representing an IANA time zone.";

pub(super) const ZONEINFO_NOT_FOUND_DOC: &str =
    "Exception raised when a ZoneInfo key cannot be found.";

pub(super) const INVALID_TZPATH_WARNING_DOC: &str =
    "Warning raised if an invalid path is specified in PYTHONTZPATH.";

/// Return the docstring of a native `zoneinfo` callable by its registry key.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let doc = match registry_key {
        "zoneinfo.reset_tzpath" => Some("Reset global TZPATH."),
        "zoneinfo.available_timezones" => {
            Some("Returns a set containing all available time zones.")
        }
        "zoneinfo.__getattr__" | "zoneinfo.__dir__" => None,
        "zoneinfo.ZoneInfo.no_cache" => {
            Some("Get a new instance of ZoneInfo, bypassing the cache.")
        }
        "zoneinfo.ZoneInfo.from_file" => Some("Create a ZoneInfo file from a file object."),
        "zoneinfo.ZoneInfo.clear_cache" => Some("Clear the ZoneInfo cache."),
        "zoneinfo.ZoneInfo.utcoffset" => Some(
            "Retrieve a timedelta representing the UTC offset in a zone at the given datetime.",
        ),
        "zoneinfo.ZoneInfo.dst" => Some(
            "Retrieve a timedelta representing the amount of DST applied in a zone at the given datetime.",
        ),
        "zoneinfo.ZoneInfo.tzname" => Some(
            "Retrieve a string containing the abbreviation for the time zone that applies in a zone at a given datetime.",
        ),
        "zoneinfo.ZoneInfo.fromutc" => Some(
            "Given a datetime with local time in UTC, retrieve an adjusted datetime in local time.",
        ),
        "zoneinfo.ZoneInfo.__new__"
        | "zoneinfo.ZoneInfo.__init_subclass__"
        | "zoneinfo.ZoneInfo.__repr__"
        | "zoneinfo.ZoneInfo.__str__"
        | "zoneinfo.ZoneInfo.__reduce__"
        | "zoneinfo.ZoneInfo._unpickle" => None,
        _ => return None,
    };
    Some(doc)
}
