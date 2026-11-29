//! Docstrings of `html.parser` and `_markupbase`, verbatim from CPython
//! 3.12.3 `Lib/html/parser.py` and `Lib/_markupbase.py`.

pub(crate) const HTML_PARSER_DOC: &str = "A parser for HTML and XHTML.";

pub(crate) const MARKUPBASE_DOC: &str = "Shared support for scanning document type declarations in HTML and XHTML.\n\nThis module is used as a foundation for the html.parser module.  It has no\ndocumented public API and should not be used directly.\n\n";

pub(crate) const HTML_PARSER_CLASS_DOC: &str = "Find tags and other markup and call handler functions.\n\n    Usage:\n        p = HTMLParser()\n        p.feed(data)\n        ...\n        p.close()\n\n    Start tags are handled by calling self.handle_starttag() or\n    self.handle_startendtag(); end tags by self.handle_endtag().  The\n    data between tags is passed from the parser to the derived class\n    by calling self.handle_data() with the data as argument (the data\n    may be split up in arbitrary chunks).  If convert_charrefs is\n    True the character references are converted automatically to the\n    corresponding Unicode character (and self.handle_data() is no\n    longer split in chunks), otherwise they are passed by calling\n    self.handle_entityref() or self.handle_charref() with the string\n    containing respectively the named or numeric reference as the\n    argument.\n    ";

pub(crate) const PARSER_BASE_CLASS_DOC: &str = "Parser base class which provides some common support methods used\n    by the SGML/HTML and XHTML parsers.";

/// The docstring of a native `html.parser` callable, by registry name:
/// `Some(None)` for the `def`s CPython leaves undocumented.
pub(crate) fn html_parser_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("html.parser.HTMLParser.")?;
    let doc = match name {
        "__init__" => {
            "Initialize and reset this instance.\n\n        If convert_charrefs is True (the default), all character references\n        are automatically converted to the corresponding Unicode characters.\n        "
        }
        "reset" => "Reset this instance.  Loses all unprocessed data.",
        "feed" => {
            "Feed data to the parser.\n\n        Call this as often as you want, with as little or as much text\n        as you want (may include '\\n').\n        "
        }
        "close" => "Handle any buffered data.",
        "get_starttag_text" => "Return full source of start tag: '<...>'.",
        _ => return Some(None),
    };
    Some(Some(doc))
}

/// The docstring of a native `_markupbase` callable, by registry name:
/// `Some(None)` for the `def`s CPython leaves undocumented.
pub(crate) fn markupbase_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("_markupbase.ParserBase.")?;
    let doc = match name {
        "getpos" => "Return current line number and offset.",
        _ => return Some(None),
    };
    Some(Some(doc))
}
