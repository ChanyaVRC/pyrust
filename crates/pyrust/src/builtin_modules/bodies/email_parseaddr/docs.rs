//! CPython 3.12.3's docstrings for `email._parseaddr`
//! (`Lib/email/_parseaddr.py`), read back by `__doc__`.  Generated from the
//! live 3.12.3 objects.

/// The module docstring.
pub(crate) const MODULE_DOC: &str = r##"Email address parsing code.

Lifted directly from rfc822.py.  This should eventually be rewritten.
"##;

/// `AddrlistClass.__doc__`.
pub(crate) const ADDRLISTCLASS_DOC: &str = r##"Address parser class by Ben Escoto.

    To understand what this class does, it helps to have a copy of RFC 2822 in
    front of you.

    Note: this class interface is deprecated and may be removed in the future.
    Use email.utils.AddressList instead.
    "##;

/// `AddressList.__doc__`.
pub(crate) const ADDRESSLIST_DOC: &str =
    r##"An AddressList encapsulates a list of parsed RFC 2822 addresses."##;

/// The docstring of a native callable of the module, by registry name.
pub(crate) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("email._parseaddr.")?;
    Some(match name {
        "parsedate_tz" => Some(
            r##"Convert a date string to a time tuple.

    Accounts for military timezones.
    "##,
        ),
        "_parsedate_tz" => Some(
            r##"Convert date to extended time tuple.

    The last (additional) element is the time zone offset in seconds, except if
    the timezone was specified as -0000.  In that case the last element is
    None.  This indicates a UTC timestamp that explicitly declaims knowledge of
    the source timezone, as opposed to a +0000 timestamp that indicates the
    source timezone really was UTC.

    "##,
        ),
        "parsedate" => Some(r##"Convert a time string to a time tuple."##),
        "mktime_tz" => {
            Some(r##"Turn a 10-tuple as returned by parsedate_tz() into a POSIX timestamp."##)
        }
        "quote" => Some(
            r##"Prepare string to be used in a quoted string.

    Turns backslash and double quote characters into quoted pairs.  These
    are the only characters that need to be quoted inside a quoted string.
    Does not add the surrounding double quotes.
    "##,
        ),
        "AddrlistClass.__init__" => Some(
            r##"Initialize a new instance.

        `field' is an unparsed address header field, containing
        one or more addresses.
        "##,
        ),
        "AddrlistClass.gotonext" => Some(r##"Skip white space and extract comments."##),
        "AddrlistClass.getaddrlist" => Some(
            r##"Parse all addresses.

        Returns a list containing all of the addresses.
        "##,
        ),
        "AddrlistClass.getaddress" => Some(r##"Parse the next address."##),
        "AddrlistClass.getrouteaddr" => Some(
            r##"Parse a route address (Return-path value).

        This method just skips all the route stuff and returns the addrspec.
        "##,
        ),
        "AddrlistClass.getaddrspec" => Some(r##"Parse an RFC 2822 addr-spec."##),
        "AddrlistClass.getdomain" => Some(r##"Get the complete domain name from an address."##),
        "AddrlistClass.getdelimited" => Some(
            r##"Parse a header fragment delimited by special characters.

        `beginchar' is the start character for the fragment.
        If self is not looking at an instance of `beginchar' then
        getdelimited returns the empty string.

        `endchars' is a sequence of allowable end-delimiting characters.
        Parsing stops when one of these is encountered.

        If `allowcomments' is non-zero, embedded RFC 2822 comments are allowed
        within the parsed fragment.
        "##,
        ),
        "AddrlistClass.getquote" => Some(r##"Get a quote-delimited fragment from self's field."##),
        "AddrlistClass.getcomment" => {
            Some(r##"Get a parenthesis-delimited fragment from self's field."##)
        }
        "AddrlistClass.getdomainliteral" => Some(r##"Parse an RFC 2822 domain-literal."##),
        "AddrlistClass.getatom" => Some(
            r##"Parse an RFC 2822 atom.

        Optional atomends specifies a different set of end token delimiters
        (the default is to use self.atomends).  This is used e.g. in
        getphraselist() since phrase endings must not include the `.' (which
        is legal in phrases)."##,
        ),
        "AddrlistClass.getphraselist" => Some(
            r##"Parse a sequence of RFC 2822 phrases.

        A phrase is a sequence of words, which are in turn either RFC 2822
        atoms or quoted-strings.  Phrases are canonicalized by squeezing all
        runs of continuous whitespace into one space.
        "##,
        ),
        "AddressList.__init__" => None,
        "AddressList.__len__" => None,
        "AddressList.__add__" => None,
        "AddressList.__iadd__" => None,
        "AddressList.__sub__" => None,
        "AddressList.__isub__" => None,
        "AddressList.__getitem__" => None,
        _ => return None,
    })
}
