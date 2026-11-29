//! Docstrings of `Lib/urllib/parse.py` (CPython 3.12.3), generated from the
//! live module objects.

pub(super) const MODULE_DOC: &str = r####"Parse (absolute and relative) URLs.

urlparse module is based upon the following RFC specifications.

RFC 3986 (STD66): "Uniform Resource Identifiers" by T. Berners-Lee, R. Fielding
and L.  Masinter, January 2005.

RFC 2732 : "Format for Literal IPv6 Addresses in URL's by R.Hinden, B.Carpenter
and L.Masinter, December 1999.

RFC 2396:  "Uniform Resource Identifiers (URI)": Generic Syntax by T.
Berners-Lee, R. Fielding, and L. Masinter, August 1998.

RFC 2368: "The mailto URL scheme", by P.Hoffman , L Masinter, J. Zawinski, July 1998.

RFC 1808: "Relative Uniform Resource Locators", by R. Fielding, UC Irvine, June
1995.

RFC 1738: "Uniform Resource Locators (URL)" by T. Berners-Lee, L. Masinter, M.
McCahill, December 1994

RFC 3986 is considered the current standard and any future changes to
urlparse module should conform with it.  The urlparse module is
currently not entirely compliant with this RFC due to defacto
scenarios for parsing, and for backward compatibility purposes, some
parsing quirks from older RFCs are retained. The testcases in
test_urlparse.py provides a good indicator of parsing behavior.

The WHATWG URL Parser spec should also be considered.  We are not compliant with
it either due to existing user code API behavior expectations (Hyrum's Law).
It serves as a useful guide when making changes.
"####;

pub(super) const CLASS_DOC_RESULTMIXINSTR: &str =
    r####"Standard approach to encoding parsed results from str to bytes"####;
pub(super) const CLASS_DOC_RESULTMIXINBYTES: &str =
    r####"Standard approach to decoding parsed results from bytes to str"####;
pub(super) const CLASS_DOC_NETLOCRESULTMIXINBASE: &str =
    r####"Shared methods for the parsed result objects containing a netloc element"####;
pub(super) const CLASS_DOC_QUOTER: &str = r####"A mapping from bytes numbers (in range(0,256)) to strings.

    String values are percent-encoded byte values, unless the key < 128, and
    in either of the specified safe set, or the always safe set.
    "####;

pub(super) const DEFRAGRESULTBASE_DOC: &str = r####"
DefragResult(url, fragment)

A 2-tuple that contains the url without fragment identifier and the fragment
identifier as a separate argument.
"####;
pub(super) const DEFRAGRESULTBASE_FIELD_DOCS: &[(&str, &str)] = &[
    ("url", r####"The URL with no fragment identifier."####),
    (
        "fragment",
        r####"
Fragment identifier separated from URL, that allows indirect identification of a
secondary resource by reference to a primary resource and additional identifying
information.
"####,
    ),
];
pub(super) const SPLITRESULTBASE_DOC: &str = r####"
SplitResult(scheme, netloc, path, query, fragment)

A 5-tuple that contains the different components of a URL. Similar to
ParseResult, but does not split params.
"####;
pub(super) const SPLITRESULTBASE_FIELD_DOCS: &[(&str, &str)] = &[
    ("scheme", r####"Specifies URL scheme for the request."####),
    (
        "netloc",
        r####"
Network location where the request is made to.
"####,
    ),
    (
        "path",
        r####"
The hierarchical path, such as the path to a file to download.
"####,
    ),
    (
        "query",
        r####"
The query component, that contains non-hierarchical data, that along with data
in path component, identifies a resource in the scope of URI's scheme and
network location.
"####,
    ),
    (
        "fragment",
        r####"
Fragment identifier, that allows indirect identification of a secondary resource
by reference to a primary resource and additional identifying information.
"####,
    ),
];
pub(super) const PARSERESULTBASE_DOC: &str = r####"
ParseResult(scheme, netloc, path, params, query, fragment)

A 6-tuple that contains components of a parsed URL.
"####;
pub(super) const PARSERESULTBASE_FIELD_DOCS: &[(&str, &str)] = &[
    ("scheme", r####"Specifies URL scheme for the request."####),
    (
        "netloc",
        r####"
Network location where the request is made to.
"####,
    ),
    (
        "path",
        r####"
The hierarchical path, such as the path to a file to download.
"####,
    ),
    (
        "params",
        r####"
Parameters for last path element used to dereference the URI in order to provide
access to perform some operation on the resource.
"####,
    ),
    (
        "query",
        r####"
The query component, that contains non-hierarchical data, that along with data
in path component, identifies a resource in the scope of URI's scheme and
network location.
"####,
    ),
    (
        "fragment",
        r####"
Fragment identifier, that allows indirect identification of a secondary resource
by reference to a primary resource and additional identifying information.
"####,
    ),
];

/// The docstring of a native `urllib.parse` callable, by registry name:
/// `None` for an unknown name, `Some(None)` for a callable without one.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("urllib.parse.")?;
    Some(match name {
        "clear_cache" => {
            Some(r####"Clear internal performance caches. Undocumented; some tests want it."####)
        }
        "_noop" => None,
        "_encode_result" => None,
        "_decode_args" => None,
        "_coerce_args" => None,
        "urlparse" => Some(
            r####"Parse a URL into 6 components:
    <scheme>://<netloc>/<path>;<params>?<query>#<fragment>

    The result is a named 6-tuple with fields corresponding to the
    above. It is either a ParseResult or ParseResultBytes object,
    depending on the type of the url parameter.

    The username, password, hostname, and port sub-components of netloc
    can also be accessed as attributes of the returned object.

    The scheme argument provides the default value of the scheme
    component when no scheme is found in url.

    If allow_fragments is False, no attempt is made to separate the
    fragment component from the previous component, which can be either
    path or query.

    Note that % escapes are not expanded.
    "####,
        ),
        "_splitparams" => None,
        "_splitnetloc" => None,
        "_checknetloc" => None,
        "_check_bracketed_host" => None,
        "urlsplit" => Some(
            r####"Parse a URL into 5 components:
    <scheme>://<netloc>/<path>?<query>#<fragment>

    The result is a named 5-tuple with fields corresponding to the
    above. It is either a SplitResult or SplitResultBytes object,
    depending on the type of the url parameter.

    The username, password, hostname, and port sub-components of netloc
    can also be accessed as attributes of the returned object.

    The scheme argument provides the default value of the scheme
    component when no scheme is found in url.

    If allow_fragments is False, no attempt is made to separate the
    fragment component from the previous component, which can be either
    path or query.

    Note that % escapes are not expanded.
    "####,
        ),
        "urlunparse" => Some(
            r####"Put a parsed URL back together again.  This may result in a
    slightly different, but equivalent URL, if the URL that was parsed
    originally had redundant delimiters, e.g. a ? with an empty query
    (the draft states that these are equivalent)."####,
        ),
        "urlunsplit" => Some(
            r####"Combine the elements of a tuple as returned by urlsplit() into a
    complete URL as a string. The data argument can be any five-item iterable.
    This may result in a slightly different, but equivalent URL, if the URL that
    was parsed originally had unnecessary delimiters (for example, a ? with an
    empty query; the RFC states that these are equivalent)."####,
        ),
        "urljoin" => Some(
            r####"Join a base URL and a possibly relative URL to form an absolute
    interpretation of the latter."####,
        ),
        "urldefrag" => Some(
            r####"Removes any existing fragment from URL.

    Returns a tuple of the defragmented URL and the fragment.  If
    the URL contained no fragments, the second element is the
    empty string.
    "####,
        ),
        "unquote_to_bytes" => Some(r####"unquote_to_bytes('abc%20def') -> b'abc def'."####),
        "_unquote_impl" => None,
        "_generate_unquoted_parts" => None,
        "unquote" => Some(
            r####"Replace %xx escapes by their single-character equivalent. The optional
    encoding and errors parameters specify how to decode percent-encoded
    sequences into Unicode characters, as accepted by the bytes.decode()
    method.
    By default, percent-encoded sequences are decoded with UTF-8, and invalid
    sequences are replaced by a placeholder character.

    unquote('abc%20def') -> 'abc def'.
    "####,
        ),
        "parse_qs" => Some(
            r####"Parse a query given as a string argument.

        Arguments:

        qs: percent-encoded query string to be parsed

        keep_blank_values: flag indicating whether blank values in
            percent-encoded queries should be treated as blank strings.
            A true value indicates that blanks should be retained as
            blank strings.  The default false value indicates that
            blank values are to be ignored and treated as if they were
            not included.

        strict_parsing: flag indicating what to do with parsing errors.
            If false (the default), errors are silently ignored.
            If true, errors raise a ValueError exception.

        encoding and errors: specify how to decode percent-encoded sequences
            into Unicode characters, as accepted by the bytes.decode() method.

        max_num_fields: int. If set, then throws a ValueError if there
            are more than n fields read by parse_qsl().

        separator: str. The symbol to use for separating the query arguments.
            Defaults to &.

        Returns a dictionary.
    "####,
        ),
        "parse_qsl" => Some(
            r####"Parse a query given as a string argument.

        Arguments:

        qs: percent-encoded query string to be parsed

        keep_blank_values: flag indicating whether blank values in
            percent-encoded queries should be treated as blank strings.
            A true value indicates that blanks should be retained as blank
            strings.  The default false value indicates that blank values
            are to be ignored and treated as if they were  not included.

        strict_parsing: flag indicating what to do with parsing errors. If
            false (the default), errors are silently ignored. If true,
            errors raise a ValueError exception.

        encoding and errors: specify how to decode percent-encoded sequences
            into Unicode characters, as accepted by the bytes.decode() method.

        max_num_fields: int. If set, then throws a ValueError
            if there are more than n fields read by parse_qsl().

        separator: str. The symbol to use for separating the query arguments.
            Defaults to &.

        Returns a list, as G-d intended.
    "####,
        ),
        "unquote_plus" => Some(
            r####"Like unquote(), but also replace plus signs by spaces, as required for
    unquoting HTML form values.

    unquote_plus('%7e/abc+def') -> '~/abc def'
    "####,
        ),
        "__getattr__" => None,
        "quote" => Some(
            r####"quote('abc def') -> 'abc%20def'

    Each part of a URL, e.g. the path info, the query, etc., has a
    different set of reserved characters that must be quoted. The
    quote function offers a cautious (not minimal) way to quote a
    string for most of these parts.

    RFC 3986 Uniform Resource Identifier (URI): Generic Syntax lists
    the following (un)reserved characters.

    unreserved    = ALPHA / DIGIT / "-" / "." / "_" / "~"
    reserved      = gen-delims / sub-delims
    gen-delims    = ":" / "/" / "?" / "#" / "[" / "]" / "@"
    sub-delims    = "!" / "$" / "&" / "'" / "(" / ")"
                  / "*" / "+" / "," / ";" / "="

    Each of the reserved characters is reserved in some component of a URL,
    but not necessarily in all of them.

    The quote function %-escapes all characters that are neither in the
    unreserved chars ("always safe") nor the additional chars set via the
    safe arg.

    The default for the safe arg is '/'. The character is reserved, but in
    typical usage the quote function is being called on a path where the
    existing slash characters are to be preserved.

    Python 3.7 updates from using RFC 2396 to RFC 3986 to quote URL strings.
    Now, "~" is included in the set of unreserved characters.

    string and safe may be either str or bytes objects. encoding and errors
    must not be specified if string is a bytes object.

    The optional encoding and errors parameters specify how to deal with
    non-ASCII characters, as accepted by the str.encode method.
    By default, encoding='utf-8' (characters are encoded with UTF-8), and
    errors='strict' (unsupported characters raise a UnicodeEncodeError).
    "####,
        ),
        "quote_plus" => Some(
            r####"Like quote(), but also replace ' ' with '+', as required for quoting
    HTML form values. Plus signs in the original string are escaped unless
    they are included in safe. It also does not have safe default to '/'.
    "####,
        ),
        "_byte_quoter_factory" => None,
        "quote_from_bytes" => Some(
            r####"Like quote(), but accepts a bytes object rather than a str, and does
    not perform string-to-bytes encoding.  It always returns an ASCII string.
    quote_from_bytes(b'abc def?') -> 'abc%20def%3f'
    "####,
        ),
        "urlencode" => Some(
            r####"Encode a dict or sequence of two-element tuples into a URL query string.

    If any values in the query arg are sequences and doseq is true, each
    sequence element is converted to a separate parameter.

    If the query arg is a sequence of two-element tuples, the order of the
    parameters in the output will match the order of parameters in the
    input.

    The components of a query arg may each be either a string or a bytes type.

    The safe, encoding, and errors parameters are passed down to the function
    specified by quote_via (encoding and errors only if a component is a str).
    "####,
        ),
        "to_bytes" => None,
        "_to_bytes" => Some(r####"to_bytes(u"URL") --> 'URL'."####),
        "unwrap" => Some(
            r####"Transform a string like '<URL:scheme://host/path>' into 'scheme://host/path'.

    The string is returned unchanged if it's not a wrapped URL.
    "####,
        ),
        "splittype" => None,
        "_splittype" => Some(r####"splittype('type:opaquestring') --> 'type', 'opaquestring'."####),
        "splithost" => None,
        "_splithost" => {
            Some(r####"splithost('//host[:port]/path') --> 'host[:port]', '/path'."####)
        }
        "splituser" => None,
        "_splituser" => Some(
            r####"splituser('user[:passwd]@host[:port]') --> 'user[:passwd]', 'host[:port]'."####,
        ),
        "splitpasswd" => None,
        "_splitpasswd" => Some(r####"splitpasswd('user:passwd') -> 'user', 'passwd'."####),
        "splitport" => None,
        "_splitport" => Some(r####"splitport('host:port') --> 'host', 'port'."####),
        "splitnport" => None,
        "_splitnport" => Some(
            r####"Split host and port, returning numeric port.
    Return given default port if no ':' found; defaults to -1.
    Return numerical port if a valid number is found after ':'.
    Return None if ':' but not a valid number."####,
        ),
        "splitquery" => None,
        "_splitquery" => Some(r####"splitquery('/path?query') --> '/path', 'query'."####),
        "splittag" => None,
        "_splittag" => Some(r####"splittag('/path#tag') --> '/path', 'tag'."####),
        "splitattr" => None,
        "_splitattr" => Some(
            r####"splitattr('/path;attr1=value1;attr2=value2;...') ->
        '/path', ['attr1=value1', 'attr2=value2', ...]."####,
        ),
        "splitvalue" => None,
        "_splitvalue" => Some(r####"splitvalue('attr=value') --> 'attr', 'value'."####),
        "_ResultMixinStr.encode" => None,
        "_ResultMixinBytes.decode" => None,
        "_NetlocResultMixinBase.username" => None,
        "_NetlocResultMixinBase.password" => None,
        "_NetlocResultMixinBase.hostname" => None,
        "_NetlocResultMixinBase.port" => None,
        "_NetlocResultMixinStr._userinfo" => None,
        "_NetlocResultMixinStr._hostinfo" => None,
        "_NetlocResultMixinBytes._userinfo" => None,
        "_NetlocResultMixinBytes._hostinfo" => None,
        "DefragResult.geturl" => None,
        "SplitResult.geturl" => None,
        "ParseResult.geturl" => None,
        "DefragResultBytes.geturl" => None,
        "SplitResultBytes.geturl" => None,
        "ParseResultBytes.geturl" => None,
        "_Quoter.__init__" => Some(r####"safe: bytes object."####),
        "_Quoter.__repr__" => None,
        "_Quoter.__missing__" => None,
        _ => return None,
    })
}
