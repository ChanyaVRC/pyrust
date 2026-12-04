//! CPython 3.12.3's docstrings for the methods of the `io` base classes
//! (`_io._IOBase`, `_io._RawIOBase`, `_io._BufferedIOBase`, `_io._TextIOBase`),
//! read back by `__doc__`.

/// Lookup table for `native_callable_doc` (`io.<Class>.<method>`).
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("io.")?;
    Some(match name {
        "IOBase.__iter__" => Some(r#"Implement iter(self)."#),
        "IOBase.__next__" => Some(r#"Implement next(self)."#),
        "IOBase.__del__" => None,
        "IOBase.seek" => Some(
            r#"Change the stream position to the given byte offset.

  offset
    The stream position, relative to 'whence'.
  whence
    The relative position to seek from.

The offset is interpreted relative to the position indicated by whence.
Values for whence are:

* os.SEEK_SET or 0 -- start of stream (the default); offset should be zero or positive
* os.SEEK_CUR or 1 -- current stream position; offset may be negative
* os.SEEK_END or 2 -- end of stream; offset is usually negative

Return the new absolute position."#,
        ),
        "IOBase.tell" => Some(r#"Return current stream position."#),
        "IOBase.truncate" => Some(
            r#"Truncate file to size bytes.

File pointer is left unchanged. Size defaults to the current IO position
as reported by tell(). Return the new size."#,
        ),
        "IOBase.flush" => Some(
            r#"Flush write buffers, if applicable.

This is not implemented for read-only and non-blocking streams."#,
        ),
        "IOBase.close" => Some(
            r#"Flush and close the IO object.

This method has no effect if the file is already closed."#,
        ),
        "IOBase.seekable" => Some(
            r#"Return whether object supports random access.

If False, seek(), tell() and truncate() will raise OSError.
This method may need to do a test seek()."#,
        ),
        "IOBase.readable" => Some(
            r#"Return whether object was opened for reading.

If False, read() will raise OSError."#,
        ),
        "IOBase.writable" => Some(
            r#"Return whether object was opened for writing.

If False, write() will raise OSError."#,
        ),
        "IOBase._checkClosed" => None,
        "IOBase._checkSeekable" => None,
        "IOBase._checkReadable" => None,
        "IOBase._checkWritable" => None,
        "IOBase.fileno" => Some(
            r#"Return underlying file descriptor if one exists.

Raise OSError if the IO object does not use a file descriptor."#,
        ),
        "IOBase.isatty" => Some(
            r#"Return whether this is an 'interactive' stream.

Return False if it can't be determined."#,
        ),
        "IOBase.__enter__" => None,
        "IOBase.__exit__" => None,
        "IOBase.readline" => Some(
            r#"Read and return a line from the stream.

If size is specified, at most size bytes will be read.

The line terminator is always b'\n' for binary files; for text
files, the newlines argument to open can be used to select the line
terminator(s) recognized."#,
        ),
        "IOBase.readlines" => Some(
            r#"Return a list of lines from the stream.

hint can be specified to control the number of lines read: no more
lines will be read if the total size (in bytes/characters) of all
lines so far exceeds hint."#,
        ),
        "IOBase.writelines" => Some(
            r#"Write a list of lines to stream.

Line separators are not added, so it is usual for each of the
lines provided to have a line separator at the end."#,
        ),
        "IOBase.closed.__get__" => None,
        "RawIOBase.read" => None,
        "RawIOBase.readall" => Some(r#"Read until EOF, using multiple read() call."#),
        "RawIOBase.readinto" => None,
        "RawIOBase.write" => None,
        "BufferedIOBase.detach" => Some(
            r#"Disconnect this buffer from its underlying raw stream and return it.

After the raw stream has been detached, the buffer is in an unusable
state."#,
        ),
        "BufferedIOBase.read" => Some(
            r#"Read and return up to n bytes.

If the size argument is omitted, None, or negative, read and
return all data until EOF.

If the size argument is positive, and the underlying raw stream is
not 'interactive', multiple raw reads may be issued to satisfy
the byte count (unless EOF is reached first).
However, for interactive raw streams (as well as sockets and pipes),
at most one raw read will be issued, and a short result does not
imply that EOF is imminent.

Return an empty bytes object on EOF.

Return None if the underlying raw stream was open in non-blocking
mode and no data is available at the moment."#,
        ),
        "BufferedIOBase.read1" => Some(
            r#"Read and return up to size bytes, with at most one read() call to the underlying raw stream.

Return an empty bytes object on EOF.
A short result does not imply that EOF is imminent."#,
        ),
        "BufferedIOBase.readinto" => None,
        "BufferedIOBase.readinto1" => None,
        "BufferedIOBase.write" => Some(
            r#"Write buffer b to the IO stream.

Return the number of bytes written, which is always
the length of b in bytes.

Raise BlockingIOError if the buffer is full and the
underlying raw stream cannot accept more data at the moment."#,
        ),
        "TextIOBase.detach" => Some(
            r#"Separate the underlying buffer from the TextIOBase and return it.

After the underlying buffer has been detached, the TextIO is in an unusable state."#,
        ),
        "TextIOBase.read" => Some(
            r#"Read at most size characters from stream.

Read from underlying buffer until we have size characters or we hit EOF.
If size is negative or omitted, read until EOF."#,
        ),
        "TextIOBase.readline" => Some(
            r#"Read until newline or EOF.

Return an empty string if EOF is hit immediately.
If size is specified, at most size characters will be read."#,
        ),
        "TextIOBase.write" => Some(
            r#"Write string s to stream.

Return the number of characters written
(which is always equal to the length of the string)."#,
        ),
        "TextIOBase.encoding.__get__" => Some(
            r#"Encoding of the text stream.

Subclasses should override.
"#,
        ),
        "TextIOBase.newlines.__get__" => Some(
            r#"Line endings translated so far.

Only line endings translated during reading are considered.

Subclasses should override.
"#,
        ),
        "TextIOBase.errors.__get__" => Some(
            r#"The error setting of the decoder or encoder.

Subclasses should override.
"#,
        ),
        _ => return None,
    })
}
