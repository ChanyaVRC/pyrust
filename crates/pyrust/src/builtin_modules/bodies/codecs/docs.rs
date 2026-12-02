//! CPython 3.12.3 docstrings for the native `codecs` module, classes, and
//! callables.

pub(super) const MODULE_DOC: &str = r#" codecs -- Python Codec Registry, API and helpers.


Written by Marc-Andre Lemburg (mal@lemburg.com).

(c) Copyright CNRI, All Rights Reserved. NO WARRANTY.

"#;

pub(super) const CODEC_INFO_DOC: &str = "Codec details when looking up the codec registry";

pub(super) const CODEC_DOC: &str = r#" Defines the interface for stateless encoders/decoders.

        The .encode()/.decode() methods may use different error
        handling schemes by providing the errors argument. These
        string values are predefined:

         'strict' - raise a ValueError error (or a subclass)
         'ignore' - ignore the character and continue with the next
         'replace' - replace with a suitable replacement character;
                    Python will use the official U+FFFD REPLACEMENT
                    CHARACTER for the builtin Unicode codecs on
                    decoding and '?' on encoding.
         'surrogateescape' - replace with private code points U+DCnn.
         'xmlcharrefreplace' - Replace with the appropriate XML
                               character reference (only for encoding).
         'backslashreplace'  - Replace with backslashed escape sequences.
         'namereplace'       - Replace with \N{...} escape sequences
                               (only for encoding).

        The set of allowed values can be extended via register_error.

    "#;

pub(super) const INCREMENTAL_ENCODER_DOC: &str = r#"
    An IncrementalEncoder encodes an input in multiple steps. The input can
    be passed piece by piece to the encode() method. The IncrementalEncoder
    remembers the state of the encoding process between calls to encode().
    "#;

pub(super) const BUFFERED_INCREMENTAL_ENCODER_DOC: &str = r#"
    This subclass of IncrementalEncoder can be used as the baseclass for an
    incremental encoder if the encoder must keep some of the output in a
    buffer between calls to encode().
    "#;

pub(super) const INCREMENTAL_DECODER_DOC: &str = r#"
    An IncrementalDecoder decodes an input in multiple steps. The input can
    be passed piece by piece to the decode() method. The IncrementalDecoder
    remembers the state of the decoding process between calls to decode().
    "#;

pub(super) const BUFFERED_INCREMENTAL_DECODER_DOC: &str = r#"
    This subclass of IncrementalDecoder can be used as the baseclass for an
    incremental decoder if the decoder must be able to handle incomplete
    byte sequences.
    "#;

pub(super) const STREAM_READER_WRITER_DOC: &str = r#" StreamReaderWriter instances allow wrapping streams which
        work in both read and write modes.

        The design is such that one can use the factory functions
        returned by the codec.lookup() function to construct the
        instance.

    "#;

pub(super) const STREAM_RECODER_DOC: &str = r#" StreamRecoder instances translate data from one encoding to another.

        They use the complete set of APIs returned by the
        codecs.lookup() function to implement their task.

        Data written to the StreamRecoder is first decoded into an
        intermediate format (depending on the "decode" codec) and then
        written to the underlying stream using an instance of the provided
        Writer class.

        In the other direction, data is read from the underlying stream using
        a Reader instance and then encoded and returned to the caller.

    "#;

pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let rest = registry_key.strip_prefix("codecs.")?;
    let doc = match rest {
        "register" => Some(
            "Register a codec search function.\n\nSearch functions are expected to take one argument, the encoding name in\nall lower case letters, with hyphens and spaces converted to underscores,\nand return a tuple of functions (encoder, decoder, stream_reader, stream_writer)\n(or a CodecInfo object).",
        ),
        "unregister" => Some("Unregister a codec search function and clear the registry's cache."),
        "lookup" => Some(
            "Looks up a codec tuple in the Python codec registry and returns a CodecInfo object.",
        ),
        "encode" => Some("Encodes obj using the registered encoder for encoding."),
        "decode" => Some("Decodes obj using the registered decoder for encoding."),
        "register_error" => Some(
            "Register the specified error handler under the name errors.\n\nhandler must be a callable object, that will be called with an exception\ninstance containing information about the location of the encoding/decoding\nerror and must return a (replacement, new position) tuple.",
        ),
        "lookup_error" => Some(
            "lookup_error(errors) -> handler\n\nReturn the error handler for the specified error handling name or raise a\nLookupError, if no handler exists under this name.",
        ),
        "strict_errors" => Some(
            "Implements the 'strict' error handling, which raises a UnicodeError on coding errors.",
        ),
        "ignore_errors" => Some(
            "Implements the 'ignore' error handling, which ignores malformed data and continues.",
        ),
        "replace_errors" => Some(
            "Implements the 'replace' error handling, which replaces malformed data with a replacement marker.",
        ),
        "xmlcharrefreplace_errors" => Some(
            "Implements the 'xmlcharrefreplace' error handling, which replaces an unencodable character with the appropriate XML character reference.",
        ),
        "backslashreplace_errors" => Some(
            "Implements the 'backslashreplace' error handling, which replaces malformed data with a backslashed escape sequence.",
        ),
        "namereplace_errors" => Some(
            "Implements the 'namereplace' error handling, which replaces an unencodable character with a \\N{...} escape sequence.",
        ),
        "getencoder" => Some(
            " Lookup up the codec for the given encoding and return\n        its encoder function.\n\n        Raises a LookupError in case the encoding cannot be found.\n\n    ",
        ),
        "getdecoder" => Some(
            " Lookup up the codec for the given encoding and return\n        its decoder function.\n\n        Raises a LookupError in case the encoding cannot be found.\n\n    ",
        ),
        "getincrementalencoder" => Some(
            " Lookup up the codec for the given encoding and return\n        its IncrementalEncoder class or factory function.\n\n        Raises a LookupError in case the encoding cannot be found\n        or the codecs doesn't provide an incremental encoder.\n\n    ",
        ),
        "getincrementaldecoder" => Some(
            " Lookup up the codec for the given encoding and return\n        its IncrementalDecoder class or factory function.\n\n        Raises a LookupError in case the encoding cannot be found\n        or the codecs doesn't provide an incremental decoder.\n\n    ",
        ),
        "getreader" => Some(
            " Lookup up the codec for the given encoding and return\n        its StreamReader class or factory function.\n\n        Raises a LookupError in case the encoding cannot be found.\n\n    ",
        ),
        "getwriter" => Some(
            " Lookup up the codec for the given encoding and return\n        its StreamWriter class or factory function.\n\n        Raises a LookupError in case the encoding cannot be found.\n\n    ",
        ),
        "iterencode" => Some(
            "\n    Encoding iterator.\n\n    Encodes the input strings from the iterator using an IncrementalEncoder.\n\n    errors and kwargs are passed through to the IncrementalEncoder\n    constructor.\n    ",
        ),
        "iterdecode" => Some(
            "\n    Decoding iterator.\n\n    Decodes the input strings from the iterator using an IncrementalDecoder.\n\n    errors and kwargs are passed through to the IncrementalDecoder\n    constructor.\n    ",
        ),
        "open" => Some(
            " Open an encoded file using the given mode and return\n        a wrapped version providing transparent encoding/decoding.\n\n        If encoding is not None, then the underlying encoded files are always\n        opened in binary mode. The default file mode is 'r', meaning to open\n        the file in read mode.\n    ",
        ),
        "EncodedFile" => Some(
            " Return a wrapped version of file which provides transparent\n        encoding translation.\n    ",
        ),
        "make_identity_dict" => Some(
            " make_identity_dict(rng) -> dict\n\n        Return a dictionary where elements of the rng sequence are\n        mapped to themselves.\n\n    ",
        ),
        "make_encoding_map" => Some(
            " Creates an encoding map from a decoding map.\n\n        If a target mapping in the decoding map occurs multiple\n        times, then that target is mapped to None (undefined mapping),\n        causing an exception when encountered by the charmap codec\n        during translation.\n    ",
        ),
        "charmap_build" => Some("Build an encoding map from a decoding table string."),
        "Codec.encode" => {
            Some("Encodes the object input and returns a tuple (output object, length consumed).")
        }
        "Codec.decode" => {
            Some("Decodes the object input and returns a tuple (output object, length consumed).")
        }
        "IncrementalEncoder.__init__" => Some("Creates an IncrementalEncoder instance."),
        "IncrementalEncoder.encode" => Some("Encodes input and returns the resulting object."),
        "IncrementalEncoder.reset" => Some("Resets the encoder to the initial state."),
        "IncrementalEncoder.getstate" => Some("Return the current state of the encoder."),
        "IncrementalEncoder.setstate" => Some(
            "Set the current state of the encoder. state must have been returned by getstate().",
        ),
        "IncrementalDecoder.__init__" => Some("Create an IncrementalDecoder instance."),
        "IncrementalDecoder.decode" => Some("Decode input and returns the resulting object."),
        "IncrementalDecoder.reset" => Some("Reset the decoder to the initial state."),
        "IncrementalDecoder.getstate" => Some("Return the current state of the decoder."),
        "IncrementalDecoder.setstate" => Some("Set the current state of the decoder."),
        "StreamWriter.__init__" => Some("Creates a StreamWriter instance."),
        "StreamWriter.write" => Some("Writes the object's contents encoded to self.stream."),
        "StreamWriter.writelines" => {
            Some("Writes the concatenated list of strings to the stream using .write().")
        }
        "StreamWriter.reset" => Some("Resets the codec buffers used for keeping internal state."),
        "StreamWriter.__getattr__" => Some("Inherit all other methods from the underlying stream."),
        "StreamReader.__init__" => Some("Creates a StreamReader instance."),
        "StreamReader.read" => {
            Some("Decodes data from the stream self.stream and returns the resulting object.")
        }
        "StreamReader.readline" => {
            Some("Read one line from the input stream and return the decoded data.")
        }
        "StreamReader.readlines" => {
            Some("Read all lines available on the input stream and return them as a list.")
        }
        "StreamReader.reset" => Some("Resets the codec buffers used for keeping internal state."),
        "StreamReader.seek" => Some(
            "Set the input stream's current position.\n\nResets the codec buffers used for keeping state.",
        ),
        "StreamReader.__next__" => Some("Return the next decoded line from the input stream."),
        "StreamReader.__getattr__" => Some("Inherit all other methods from the underlying stream."),
        "StreamReaderWriter.__init__" => Some("Creates a StreamReaderWriter instance."),
        "StreamReaderWriter.__next__" => {
            Some("Return the next decoded line from the input stream.")
        }
        "StreamReaderWriter.__getattr__" => {
            Some("Inherit all other methods from the underlying stream.")
        }
        "StreamRecoder.__init__" => Some("Creates a StreamRecoder instance."),
        "StreamRecoder.__next__" => Some("Return the next decoded line from the input stream."),
        "StreamRecoder.__getattr__" => {
            Some("Inherit all other methods from the underlying stream.")
        }
        _ => return None,
    };
    Some(doc)
}
