//! CPython 3.12.3 docstrings of the `gzip` module, its functions and
//! `GzipFile` (generated from the reference interpreter's `__doc__`
//! values).

pub(super) const MODULE_DOC: &str = r####"Functions that read and write gzipped files.

The user of the file doesn't have to worry about the compression,
but random access is not allowed."####;

pub(super) const GZIPFILE_DOC: &str = r####"The GzipFile class simulates most of the methods of a file object with
    the exception of the truncate() method.

    This class only supports opening files in binary mode. If you need to open a
    compressed file in text mode, use the gzip.open() function.

    "####;

pub(super) const BADGZIPFILE_DOC: &str =
    r####"Exception raised in some cases for invalid gzip files."####;

/// The docstring registered for a native callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let doc = match registry_key {
        "gzip.open" => Some(
            r####"Open a gzip-compressed file in binary or text mode.

    The filename argument can be an actual filename (a str or bytes object), or
    an existing file object to read from or write to.

    The mode argument can be "r", "rb", "w", "wb", "x", "xb", "a" or "ab" for
    binary mode, or "rt", "wt", "xt" or "at" for text mode. The default mode is
    "rb", and the default compresslevel is 9.

    For binary mode, this function is equivalent to the GzipFile constructor:
    GzipFile(filename, mode, compresslevel). In this case, the encoding, errors
    and newline arguments must not be provided.

    For text mode, a GzipFile object is created, and wrapped in an
    io.TextIOWrapper instance with the specified encoding, error handling
    behavior, and line ending(s).

    "####,
        ),
        "gzip.write32u" => None,
        "gzip._read_exact" => Some(
            r####"Read exactly *n* bytes from `fp`

    This method is required because fp may be unbuffered,
    i.e. return short reads.
    "####,
        ),
        "gzip._read_gzip_header" => Some(
            r####"Read a gzip header from `fp` and progress to the end of the header.

    Returns last mtime if header was present or None otherwise.
    "####,
        ),
        "gzip._create_simple_gzip_header" => Some(
            r####"
    Write a simple gzip header with no extra fields.
    :param compresslevel: Compresslevel used to determine the xfl bytes.
    :param mtime: The mtime (must support conversion to a 32-bit integer).
    :return: A bytes object representing the gzip header.
    "####,
        ),
        "gzip.compress" => Some(
            r####"Compress data in one shot and return the compressed string.

    compresslevel sets the compression level in range of 0-9.
    mtime can be used to set the modification time. The modification time is
    set to the current time by default.
    "####,
        ),
        "gzip.decompress" => Some(
            r####"Decompress a gzip compressed string in one shot.
    Return the decompressed string.
    "####,
        ),
        "gzip.main" => None,
        "gzip.GzipFile.__init__" => Some(
            r####"Constructor for the GzipFile class.

        At least one of fileobj and filename must be given a
        non-trivial value.

        The new class instance is based on fileobj, which can be a regular
        file, an io.BytesIO object, or any other object which simulates a file.
        It defaults to None, in which case filename is opened to provide
        a file object.

        When fileobj is not None, the filename argument is only used to be
        included in the gzip file header, which may include the original
        filename of the uncompressed file.  It defaults to the filename of
        fileobj, if discernible; otherwise, it defaults to the empty string,
        and in this case the original filename is not included in the header.

        The mode argument can be any of 'r', 'rb', 'a', 'ab', 'w', 'wb', 'x', or
        'xb' depending on whether the file will be read or written.  The default
        is the mode of fileobj if discernible; otherwise, the default is 'rb'.
        A mode of 'r' is equivalent to one of 'rb', and similarly for 'w' and
        'wb', 'a' and 'ab', and 'x' and 'xb'.

        The compresslevel argument is an integer from 0 to 9 controlling the
        level of compression; 1 is fastest and produces the least compression,
        and 9 is slowest and produces the most compression. 0 is no compression
        at all. The default is 9.

        The mtime argument is an optional numeric timestamp to be written
        to the last modification time field in the stream when compressing.
        If omitted or None, the current time is used.

        "####,
        ),
        "gzip.GzipFile.__repr__" => None,
        "gzip.GzipFile.tell" => None,
        "gzip.GzipFile.write" => None,
        "gzip.GzipFile.read" => None,
        "gzip.GzipFile.read1" => Some(
            r####"Implements BufferedIOBase.read1()

        Reads up to a buffer's worth of data if size is negative."####,
        ),
        "gzip.GzipFile.peek" => None,
        "gzip.GzipFile.close" => None,
        "gzip.GzipFile.flush" => None,
        "gzip.GzipFile.fileno" => Some(
            r####"Invoke the underlying file object's fileno() method.

        This will raise AttributeError if the underlying file object
        doesn't support fileno().
        "####,
        ),
        "gzip.GzipFile.rewind" => Some(
            r####"Return the uncompressed stream file position indicator to the
        beginning of the file"####,
        ),
        "gzip.GzipFile.readable" => None,
        "gzip.GzipFile.writable" => None,
        "gzip.GzipFile.seekable" => None,
        "gzip.GzipFile.seek" => None,
        "gzip.GzipFile.readline" => None,
        "gzip.GzipFile.readlines" => Some(
            r####"Return a list of lines from the stream.

hint can be specified to control the number of lines read: no more
lines will be read if the total size (in bytes/characters) of all
lines so far exceeds hint."####,
        ),
        "gzip.GzipFile.writelines" => Some(
            r####"Write a list of lines to stream.

Line separators are not added, so it is usual for each of the
lines provided to have a line separator at the end."####,
        ),
        "gzip.GzipFile.readinto" => None,
        "gzip.GzipFile.readinto1" => None,
        "gzip.GzipFile.__enter__" => None,
        "gzip.GzipFile.__exit__" => None,
        "gzip.GzipFile.__iter__" => Some(r####"Implement iter(self)."####),
        "gzip.GzipFile.__next__" => Some(r####"Implement next(self)."####),
        "gzip.GzipFile.isatty" => Some(
            r####"Return whether this is an 'interactive' stream.

Return False if it can't be determined."####,
        ),
        "gzip.GzipFile.truncate" => Some(
            r####"Truncate file to size bytes.

File pointer is left unchanged. Size defaults to the current IO position
as reported by tell(). Return the new size."####,
        ),
        "gzip.GzipFile.detach" => Some(
            r####"Disconnect this buffer from its underlying raw stream and return it.

After the raw stream has been detached, the buffer is in an unusable
state."####,
        ),
        "gzip.GzipFile.__del__" => None,
        _ => return None,
    };
    Some(doc)
}
