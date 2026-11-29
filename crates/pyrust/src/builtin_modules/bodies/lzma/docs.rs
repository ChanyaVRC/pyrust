//! CPython 3.12.3 docstrings of the `lzma` callables (generated from the
//! reference interpreter's `__doc__` values).

pub(super) const MODULE_DOC: &str = "Interface to the liblzma compression library.\n\nThis module provides a class for reading and writing compressed files,\nclasses for incremental (de)compression, and convenience functions for\none-shot (de)compression.\n\nThese classes and functions support both the XZ and legacy LZMA\ncontainer formats, as well as raw compressed data streams.\n";

pub(super) const LZMAFILE_DOC: &str = "A file object providing transparent LZMA (de)compression.\n\n    An LZMAFile can act as a wrapper for an existing file object, or\n    refer directly to a named file on disk.\n\n    Note that LZMAFile provides a *binary* file interface - data read\n    is returned as bytes, and data to be written must be given as bytes.\n    ";

/// The docstring registered for a native callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let doc = match registry_key {
        "lzma.open" => {
            "Open an LZMA-compressed file in binary or text mode.\n\n    filename can be either an actual file name (given as a str, bytes,\n    or PathLike object), in which case the named file is opened, or it\n    can be an existing file object to read from or write to.\n\n    The mode argument can be \"r\", \"rb\" (default), \"w\", \"wb\", \"x\", \"xb\",\n    \"a\", or \"ab\" for binary mode, or \"rt\", \"wt\", \"xt\", or \"at\" for text\n    mode.\n\n    The format, check, preset and filters arguments specify the\n    compression settings, as for LZMACompressor, LZMADecompressor and\n    LZMAFile.\n\n    For binary mode, this function is equivalent to the LZMAFile\n    constructor: LZMAFile(filename, mode, ...). In this case, the\n    encoding, errors and newline arguments must not be provided.\n\n    For text mode, an LZMAFile object is created, and wrapped in an\n    io.TextIOWrapper instance with the specified encoding, error\n    handling behavior, and line ending(s).\n\n    "
        }
        "lzma.compress" => {
            "Compress a block of data.\n\n    Refer to LZMACompressor's docstring for a description of the\n    optional arguments *format*, *check*, *preset* and *filters*.\n\n    For incremental compression, use an LZMACompressor instead.\n    "
        }
        "lzma.decompress" => {
            "Decompress a block of data.\n\n    Refer to LZMADecompressor's docstring for a description of the\n    optional arguments *format*, *check* and *filters*.\n\n    For incremental decompression, use an LZMADecompressor instead.\n    "
        }
        "lzma.LZMAFile.__init__" => {
            "Open an LZMA-compressed file in binary mode.\n\n        filename can be either an actual file name (given as a str,\n        bytes, or PathLike object), in which case the named file is\n        opened, or it can be an existing file object to read from or\n        write to.\n\n        mode can be \"r\" for reading (default), \"w\" for (over)writing,\n        \"x\" for creating exclusively, or \"a\" for appending. These can\n        equivalently be given as \"rb\", \"wb\", \"xb\" and \"ab\" respectively.\n\n        format specifies the container format to use for the file.\n        If mode is \"r\", this defaults to FORMAT_AUTO. Otherwise, the\n        default is FORMAT_XZ.\n\n        check specifies the integrity check to use. This argument can\n        only be used when opening a file for writing. For FORMAT_XZ,\n        the default is CHECK_CRC64. FORMAT_ALONE and FORMAT_RAW do not\n        support integrity checks - for these formats, check must be\n        omitted, or be CHECK_NONE.\n\n        When opening a file for reading, the *preset* argument is not\n        meaningful, and should be omitted. The *filters* argument should\n        also be omitted, except when format is FORMAT_RAW (in which case\n        it is required).\n\n        When opening a file for writing, the settings used by the\n        compressor can be specified either as a preset compression\n        level (with the *preset* argument), or in detail as a custom\n        filter chain (with the *filters* argument). For FORMAT_XZ and\n        FORMAT_ALONE, the default is to use the PRESET_DEFAULT preset\n        level. For FORMAT_RAW, the caller must always specify a filter\n        chain; the raw compressor does not support preset compression\n        levels.\n\n        preset (if provided) should be an integer in the range 0-9,\n        optionally OR-ed with the constant PRESET_EXTREME.\n\n        filters (if provided) should be a sequence of dicts. Each dict\n        should have an entry for \"id\" indicating ID of the filter, plus\n        additional entries for options to the filter.\n        "
        }
        "lzma.LZMAFile.close" => {
            "Flush and close the file.\n\n        May be called more than once without error. Once the file is\n        closed, any other operation on it will raise a ValueError.\n        "
        }
        "lzma.LZMAFile.fileno" => "Return the file descriptor for the underlying file.",
        "lzma.LZMAFile.seekable" => "Return whether the file supports seeking.",
        "lzma.LZMAFile.readable" => "Return whether the file was opened for reading.",
        "lzma.LZMAFile.writable" => "Return whether the file was opened for writing.",
        "lzma.LZMAFile.peek" => {
            "Return buffered data without advancing the file position.\n\n        Always returns at least one byte of data, unless at EOF.\n        The exact number of bytes returned is unspecified.\n        "
        }
        "lzma.LZMAFile.read" => {
            "Read up to size uncompressed bytes from the file.\n\n        If size is negative or omitted, read until EOF is reached.\n        Returns b\"\" if the file is already at EOF.\n        "
        }
        "lzma.LZMAFile.read1" => {
            "Read up to size uncompressed bytes, while trying to avoid\n        making multiple reads from the underlying stream. Reads up to a\n        buffer's worth of data if size is negative.\n\n        Returns b\"\" if the file is at EOF.\n        "
        }
        "lzma.LZMAFile.readline" => {
            "Read a line of uncompressed bytes from the file.\n\n        The terminating newline (if present) is retained. If size is\n        non-negative, no more than size bytes will be read (in which\n        case the line may be incomplete). Returns b'' if already at EOF.\n        "
        }
        "lzma.LZMAFile.write" => {
            "Write a bytes object to the file.\n\n        Returns the number of uncompressed bytes written, which is\n        always the length of data in bytes. Note that due to buffering,\n        the file on disk may not reflect the data written until close()\n        is called.\n        "
        }
        "lzma.LZMAFile.seek" => {
            "Change the file position.\n\n        The new position is specified by offset, relative to the\n        position indicated by whence. Possible values for whence are:\n\n            0: start of stream (default): offset must not be negative\n            1: current stream position\n            2: end of stream; offset must not be positive\n\n        Returns the new file position.\n\n        Note that seeking is emulated, so depending on the parameters,\n        this operation may be extremely slow.\n        "
        }
        "lzma.LZMAFile.tell" => "Return the current file position.",
        _ => return None,
    };
    Some(Some(doc))
}
