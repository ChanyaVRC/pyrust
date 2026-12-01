//! CPython 3.12.3's docstrings and signatures for `email.parser`
//! (`Lib/email/parser.py`), read back by `__doc__` and
//! `__text_signature__`.  Generated from the live 3.12.3 objects.

/// The module docstring.
pub(crate) const MODULE_DOC: &str = r##"A parser of RFC 2822 and MIME email messages."##;

const PARSER__INIT: &str = r##"Parser of RFC 2822 and MIME email messages.

        Creates an in-memory object tree representing the email message, which
        can then be manipulated and turned over to a Generator to return the
        textual representation of the message.

        The string must be formatted as a block of RFC 2822 headers and header
        continuation lines, optionally preceded by a `Unix-from' header.  The
        header block is terminated either by the end of the string or by a
        blank line.

        _class is the class to instantiate for new message objects when they
        must be created.  This class must have a constructor that can take
        zero arguments.  Default is Message.Message.

        The policy keyword specifies a policy object that controls a number of
        aspects of the parser's operation.  The default policy maintains
        backward compatibility.

        "##;
const PARSER_PARSE: &str = r##"Create a message structure from the data in a file.

        Reads all the data from the file and returns the root of the message
        structure.  Optional headersonly is a flag specifying whether to stop
        parsing after reading the headers or not.  The default is False,
        meaning it parses the entire contents of the file.
        "##;
const PARSER_PARSESTR: &str = r##"Create a message structure from a string.

        Returns the root of the message structure.  Optional headersonly is a
        flag specifying whether to stop parsing after reading the headers or
        not.  The default is False, meaning it parses the entire contents of
        the file.
        "##;
const BYTESPARSER__INIT: &str = r##"Parser of binary RFC 2822 and MIME email messages.

        Creates an in-memory object tree representing the email message, which
        can then be manipulated and turned over to a Generator to return the
        textual representation of the message.

        The input must be formatted as a block of RFC 2822 headers and header
        continuation lines, optionally preceded by a `Unix-from' header.  The
        header block is terminated either by the end of the input or by a
        blank line.

        _class is the class to instantiate for new message objects when they
        must be created.  This class must have a constructor that can take
        zero arguments.  Default is Message.Message.
        "##;
const BYTESPARSER_PARSE: &str = r##"Create a message structure from the data in a binary file.

        Reads all the data from the file and returns the root of the message
        structure.  Optional headersonly is a flag specifying whether to stop
        parsing after reading the headers or not.  The default is False,
        meaning it parses the entire contents of the file.
        "##;
const BYTESPARSER_PARSEBYTES: &str = r##"Create a message structure from a byte string.

        Returns the root of the message structure.  Optional headersonly is a
        flag specifying whether to stop parsing after reading the headers or
        not.  The default is False, meaning it parses the entire contents of
        the file.
        "##;

/// The docstring of a native callable of the module, by registry name.
pub(crate) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("email.parser.")?;
    Some(match name {
        "Parser.__init__" => Some(PARSER__INIT),
        "Parser.parse" => Some(PARSER_PARSE),
        "Parser.parsestr" => Some(PARSER_PARSESTR),
        "HeaderParser.parse" => None,
        "HeaderParser.parsestr" => None,
        "BytesParser.__init__" => Some(BYTESPARSER__INIT),
        "BytesParser.parse" => Some(BYTESPARSER_PARSE),
        "BytesParser.parsebytes" => Some(BYTESPARSER_PARSEBYTES),
        "BytesHeaderParser.parse" => None,
        "BytesHeaderParser.parsebytes" => None,
        _ => return None,
    })
}

/// `__text_signature__` of a class method, by name.
pub(crate) fn text_signature(name: &str) -> Option<&'static str> {
    Some(match name {
        // `Parser.__init__` is `(self, _class=None, *, policy=Compat32())`: a
        // default `inspect` cannot rebuild from a text signature, so none is
        // reported.
        "Parser.parse" => r##"(self, fp, headersonly=False)"##,
        "Parser.parsestr" => r##"(self, text, headersonly=False)"##,
        "HeaderParser.parse" => r##"(self, fp, headersonly=True)"##,
        "HeaderParser.parsestr" => r##"(self, text, headersonly=True)"##,
        "BytesParser.__init__" => r##"(self, *args, **kw)"##,
        "BytesParser.parse" => r##"(self, fp, headersonly=False)"##,
        "BytesParser.parsebytes" => r##"(self, text, headersonly=False)"##,
        "BytesHeaderParser.parse" => r##"(self, fp, headersonly=True)"##,
        "BytesHeaderParser.parsebytes" => r##"(self, text, headersonly=True)"##,
        _ => return None,
    })
}
