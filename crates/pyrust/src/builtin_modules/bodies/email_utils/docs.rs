//! CPython 3.12.3's docstrings for `email.utils` (`Lib/email/utils.py`), read
//! back by `__doc__`.  Generated from the live 3.12.3 objects.

/// The module docstring.
pub(crate) const MODULE_DOC: &str = r##"Miscellaneous utilities."##;

/// The docstring of a native callable of the module, by registry name.
pub(crate) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("email.utils.")?;
    Some(match name {
        "_has_surrogates" => {
            Some(r##"Return True if s may contain surrogate-escaped binary data."##)
        }
        "_sanitize" => None,
        "formataddr" => Some(
            r##"The inverse of parseaddr(), this takes a 2-tuple of the form
    (realname, email_address) and returns the string value suitable
    for an RFC 2822 From, To or Cc header.

    If the first element of pair is false, then the second element is
    returned unmodified.

    The optional charset is the character set that is used to encode
    realname in case realname is not ASCII safe.  Can be an instance of str or
    a Charset-like object which has a header_encode method.  Default is
    'utf-8'.
    "##,
        ),
        "getaddresses" => Some(r##"Return a list of (REALNAME, EMAIL) for each fieldvalue."##),
        "_format_timetuple_and_zone" => None,
        "formatdate" => Some(
            r##"Returns a date string as specified by RFC 2822, e.g.:

    Fri, 09 Nov 2001 01:08:47 -0000

    Optional timeval if given is a floating point time value as accepted by
    gmtime() and localtime(), otherwise the current time is used.

    Optional localtime is a flag that when True, interprets timeval, and
    returns a date relative to the local timezone instead of UTC, properly
    taking daylight savings time into account.

    Optional argument usegmt means that the timezone is written out as
    an ascii string, not numeric one (so "GMT" instead of "+0000"). This
    is needed for HTTP, and is only used when localtime==False.
    "##,
        ),
        "format_datetime" => Some(
            r##"Turn a datetime into a date string as specified in RFC 2822.

    If usegmt is True, dt must be an aware datetime with an offset of zero.  In
    this case 'GMT' will be rendered instead of the normal +0000 required by
    RFC2822.  This is to support HTTP headers involving date stamps.
    "##,
        ),
        "make_msgid" => Some(
            r##"Returns a string suitable for RFC 2822 compliant Message-ID, e.g:

    <142480216486.20800.16526388040877946887@nightshade.la.mastaler.com>

    Optional idstring if given is a string used to strengthen the
    uniqueness of the message id.  Optional domain if given provides the
    portion of the message id after the '@'.  It defaults to the locally
    defined hostname.
    "##,
        ),
        "parsedate_to_datetime" => None,
        "parseaddr" => Some(
            r##"
    Parse addr into its constituent realname and email address parts.

    Return a tuple of realname and email address, unless the parse fails, in
    which case return a 2-tuple of ('', '').
    "##,
        ),
        "unquote" => Some(r##"Remove quotes from a string."##),
        "decode_rfc2231" => Some(r##"Decode string according to RFC 2231"##),
        "encode_rfc2231" => Some(
            r##"Encode string according to RFC 2231.

    If neither charset nor language is given, then s is returned as-is.  If
    charset is given but not language, the string is encoded using the empty
    string for language.
    "##,
        ),
        "decode_params" => Some(
            r##"Decode parameters list according to RFC 2231.

    params is a sequence of 2-tuples containing (param name, string value).
    "##,
        ),
        "collapse_rfc2231_value" => None,
        "localtime" => Some(
            r##"Return local time as an aware datetime object.

    If called without arguments, return current time.  Otherwise *dt*
    argument should be a datetime instance, and it is converted to the
    local time zone according to the system time zone database.  If *dt* is
    naive (that is, dt.tzinfo is None), it is assumed to be in local time.
    The isdst parameter is ignored.

    "##,
        ),
        _ => return None,
    })
}
