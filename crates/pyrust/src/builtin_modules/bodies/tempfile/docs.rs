// Docstrings of CPython 3.12.3 `Lib/tempfile.py`.
pub(super) const MODULE_DOC: &str = r####"Temporary files.

This module provides generic, low- and high-level interfaces for
creating temporary files and directories.  All of the interfaces
provided by this module can be used without fear of race conditions
except for 'mktemp'.  'mktemp' is subject to race conditions and
should not be used; it is provided for backward compatibility only.

The default path names are returned as str.  If you supply bytes as
input, all return values will be in bytes.  Ex:

    >>> tempfile.mkstemp()
    (4, '/tmp/tmptpu9nin8')
    >>> tempfile.mkdtemp(suffix=b'')
    b'/tmp/tmppbi8f0hy'

This module also provides some data items to the user:

  TMP_MAX  - maximum number of names that will be tried before
             giving up.
  tempdir  - If this is set to a string before the first use of
             any routine from this module, it will be considered as
             another candidate location to store temporary files.
"####;
pub(super) const CLASS_DOC_RANDOMNAMESEQUENCE: &str = r####"An instance of _RandomNameSequence generates an endless
    sequence of unpredictable strings which can safely be incorporated
    into file names.  Each string is eight characters long.  Multiple
    threads can safely use the same instance at the same time.

    _RandomNameSequence is an iterator."####;
pub(super) const CLASS_DOC_TEMPORARYFILECLOSER: &str = r####"A separate object allowing proper closing of a temporary file's
    underlying file object, without adding a __del__ method to the
    temporary file."####;
pub(super) const CLASS_DOC_TEMPORARYFILEWRAPPER: &str = r####"Temporary file wrapper

    This class provides a wrapper around files opened for
    temporary use.  In particular, it seeks to automatically
    remove the file when it is no longer needed.
    "####;
pub(super) const CLASS_DOC_SPOOLEDTEMPORARYFILE: &str = r####"Temporary file wrapper, specialized to switch from BytesIO
    or StringIO to a real file when it exceeds a certain size or
    when a fileno is needed.
    "####;
pub(super) const CLASS_DOC_TEMPORARYDIRECTORY: &str = r####"Create and return a temporary directory.  This has the same
    behavior as mkdtemp but can be used as a context manager.  For
    example:

        with TemporaryDirectory() as tmpdir:
            ...

    Upon exiting the context, the directory and everything contained
    in it are removed (unless delete=False is passed or an exception
    is raised during cleanup and ignore_cleanup_errors is not True).

    Optional Arguments:
        suffix - A str suffix for the directory name.  (see mkdtemp)
        prefix - A str prefix for the directory name.  (see mkdtemp)
        dir - A directory to create this temp dir in.  (see mkdtemp)
        ignore_cleanup_errors - False; ignore exceptions during cleanup?
        delete - True; whether the directory is automatically deleted.
    "####;

/// The docstring of a native `tempfile` callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    Some(match registry_key {
        "tempfile._exists" => None,
        "tempfile._infer_return_type" => {
            Some(r####"Look at the type of all args and divine their implied return type."####)
        }
        "tempfile._sanitize_params" => {
            Some(r####"Common parameter processing for most APIs in this module."####)
        }
        "tempfile._candidate_tempdir_list" => Some(
            r####"Generate a list of candidate temporary directories which
    _get_default_tempdir will try."####,
        ),
        "tempfile._get_default_tempdir" => Some(
            r####"Calculate the default directory to use for temporary files.
    This routine should be called exactly once.

    We determine whether or not a candidate temp dir is usable by
    trying to create and write to a file in that directory.  If this
    is successful, the test file is deleted.  To prevent denial of
    service, the name of the test file must be randomized."####,
        ),
        "tempfile._get_candidate_names" => {
            Some(r####"Common setup sequence for all user-callable interfaces."####)
        }
        "tempfile._mkstemp_inner" => {
            Some(r####"Code common to mkstemp, TemporaryFile, and NamedTemporaryFile."####)
        }
        "tempfile._dont_follow_symlinks" => None,
        "tempfile._resetperms" => None,
        "tempfile.gettempprefix" => {
            Some(r####"The default prefix for temporary directories as string."####)
        }
        "tempfile.gettempprefixb" => {
            Some(r####"The default prefix for temporary directories as bytes."####)
        }
        "tempfile._gettempdir" => Some(r####"Private accessor for tempfile.tempdir."####),
        "tempfile.gettempdir" => Some(r####"Returns tempfile.tempdir as str."####),
        "tempfile.gettempdirb" => Some(r####"Returns tempfile.tempdir as bytes."####),
        "tempfile.mkstemp" => Some(
            r####"User-callable function to create and return a unique temporary
    file.  The return value is a pair (fd, name) where fd is the
    file descriptor returned by os.open, and name is the filename.

    If 'suffix' is not None, the file name will end with that suffix,
    otherwise there will be no suffix.

    If 'prefix' is not None, the file name will begin with that prefix,
    otherwise a default prefix is used.

    If 'dir' is not None, the file will be created in that directory,
    otherwise a default directory is used.

    If 'text' is specified and true, the file is opened in text
    mode.  Else (the default) the file is opened in binary mode.

    If any of 'suffix', 'prefix' and 'dir' are not None, they must be the
    same type.  If they are bytes, the returned name will be bytes; str
    otherwise.

    The file is readable and writable only by the creating user ID.
    If the operating system uses permission bits to indicate whether a
    file is executable, the file is executable by no one. The file
    descriptor is not inherited by children of this process.

    Caller is responsible for deleting the file when done with it.
    "####,
        ),
        "tempfile.mkdtemp" => Some(
            r####"User-callable function to create and return a unique temporary
    directory.  The return value is the pathname of the directory.

    Arguments are as for mkstemp, except that the 'text' argument is
    not accepted.

    The directory is readable, writable, and searchable only by the
    creating user.

    Caller is responsible for deleting the directory when done with it.
    "####,
        ),
        "tempfile.mktemp" => Some(
            r####"User-callable function to return a unique temporary file name.  The
    file is not created.

    Arguments are similar to mkstemp, except that the 'text' argument is
    not accepted, and suffix=None, prefix=None and bytes file names are not
    supported.

    THIS FUNCTION IS UNSAFE AND SHOULD NOT BE USED.  The file name may
    refer to a file that did not exist at some point, but by the time
    you get around to creating it, someone else may have beaten you to
    the punch.
    "####,
        ),
        "tempfile.NamedTemporaryFile" => Some(
            r####"Create and return a temporary file.
    Arguments:
    'prefix', 'suffix', 'dir' -- as for mkstemp.
    'mode' -- the mode argument to io.open (default "w+b").
    'buffering' -- the buffer size argument to io.open (default -1).
    'encoding' -- the encoding argument to io.open (default None)
    'newline' -- the newline argument to io.open (default None)
    'delete' -- whether the file is automatically deleted (default True).
    'delete_on_close' -- if 'delete', whether the file is deleted on close
       (default True) or otherwise either on context manager exit
       (if context manager was used) or on object finalization. .
    'errors' -- the errors argument to io.open (default None)
    The file is created as mkstemp() would do it.

    Returns an object with a file-like interface; the name of the file
    is accessible as its 'name' attribute.  The file will be automatically
    deleted when it is closed unless the 'delete' argument is set to False.

    On POSIX, NamedTemporaryFiles cannot be automatically deleted if
    the creating process is terminated abruptly with a SIGKILL signal.
    Windows can delete the file even in this case.
    "####,
        ),
        "tempfile.TemporaryFile" => Some(
            r####"Create and return a temporary file.
        Arguments:
        'prefix', 'suffix', 'dir' -- as for mkstemp.
        'mode' -- the mode argument to io.open (default "w+b").
        'buffering' -- the buffer size argument to io.open (default -1).
        'encoding' -- the encoding argument to io.open (default None)
        'newline' -- the newline argument to io.open (default None)
        'errors' -- the errors argument to io.open (default None)
        The file is created as mkstemp() would do it.

        Returns an object with a file-like interface.  The file has no
        name, and will cease to exist when it is closed.
        "####,
        ),
        "tempfile._RandomNameSequence.rng" => None,
        "tempfile._RandomNameSequence.__iter__" => None,
        "tempfile._RandomNameSequence.__next__" => None,
        "tempfile._TemporaryFileCloser.__init__" => None,
        "tempfile._TemporaryFileCloser.cleanup" => None,
        "tempfile._TemporaryFileCloser.close" => None,
        "tempfile._TemporaryFileCloser.__del__" => None,
        "tempfile._TemporaryFileWrapper.__init__" => None,
        "tempfile._TemporaryFileWrapper.__getattr__" => None,
        "tempfile._TemporaryFileWrapper.__enter__" => None,
        "tempfile._TemporaryFileWrapper.__exit__" => None,
        "tempfile._TemporaryFileWrapper.close" => Some(
            r####"
        Close the temporary file, possibly deleting it.
        "####,
        ),
        "tempfile._TemporaryFileWrapper.__iter__" => None,
        "tempfile.SpooledTemporaryFile.__init__" => None,
        "tempfile.SpooledTemporaryFile._check" => None,
        "tempfile.SpooledTemporaryFile.rollover" => None,
        "tempfile.SpooledTemporaryFile.__enter__" => None,
        "tempfile.SpooledTemporaryFile.__exit__" => None,
        "tempfile.SpooledTemporaryFile.__iter__" => None,
        "tempfile.SpooledTemporaryFile.__del__" => None,
        "tempfile.SpooledTemporaryFile.close" => None,
        "tempfile.SpooledTemporaryFile.closed" => None,
        "tempfile.SpooledTemporaryFile.encoding" => None,
        "tempfile.SpooledTemporaryFile.errors" => None,
        "tempfile.SpooledTemporaryFile.fileno" => None,
        "tempfile.SpooledTemporaryFile.flush" => None,
        "tempfile.SpooledTemporaryFile.isatty" => None,
        "tempfile.SpooledTemporaryFile.mode" => None,
        "tempfile.SpooledTemporaryFile.name" => None,
        "tempfile.SpooledTemporaryFile.newlines" => None,
        "tempfile.SpooledTemporaryFile.readable" => None,
        "tempfile.SpooledTemporaryFile.read" => None,
        "tempfile.SpooledTemporaryFile.read1" => None,
        "tempfile.SpooledTemporaryFile.readinto" => None,
        "tempfile.SpooledTemporaryFile.readinto1" => None,
        "tempfile.SpooledTemporaryFile.readline" => None,
        "tempfile.SpooledTemporaryFile.readlines" => None,
        "tempfile.SpooledTemporaryFile.seekable" => None,
        "tempfile.SpooledTemporaryFile.seek" => None,
        "tempfile.SpooledTemporaryFile.tell" => None,
        "tempfile.SpooledTemporaryFile.truncate" => None,
        "tempfile.SpooledTemporaryFile.writable" => None,
        "tempfile.SpooledTemporaryFile.write" => None,
        "tempfile.SpooledTemporaryFile.writelines" => None,
        "tempfile.SpooledTemporaryFile.detach" => None,
        "tempfile.TemporaryDirectory.__init__" => None,
        "tempfile.TemporaryDirectory._rmtree" => None,
        "tempfile.TemporaryDirectory._cleanup" => None,
        "tempfile.TemporaryDirectory.__repr__" => None,
        "tempfile.TemporaryDirectory.__enter__" => None,
        "tempfile.TemporaryDirectory.__exit__" => None,
        "tempfile.TemporaryDirectory.cleanup" => None,
        _ => return None,
    })
}
