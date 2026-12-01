//! Docstrings of CPython 3.12.3's `Lib/tarfile.py`.

pub(super) const MODULE_DOC: &str = "Read from and write to tar format archives.\n";

pub(super) const TARERROR_DOC: &str = "Base exception.";
pub(super) const EXTRACTERROR_DOC: &str = "General exception for extract errors.";
pub(super) const READERROR_DOC: &str = "Exception for unreadable tar archives.";
pub(super) const COMPRESSIONERROR_DOC: &str = "Exception for unavailable compression methods.";
pub(super) const STREAMERROR_DOC: &str =
    "Exception for unsupported operations on stream-like TarFiles.";
pub(super) const HEADERERROR_DOC: &str = "Base exception for header errors.";
pub(super) const EMPTYHEADERERROR_DOC: &str = "Exception for empty headers.";
pub(super) const TRUNCATEDHEADERERROR_DOC: &str = "Exception for truncated headers.";
pub(super) const EOFHEADERERROR_DOC: &str = "Exception for end of file headers.";
pub(super) const INVALIDHEADERERROR_DOC: &str = "Exception for invalid headers.";
pub(super) const SUBSEQUENTHEADERERROR_DOC: &str =
    "Exception for missing and invalid extended headers.";

pub(super) const LOWLEVELFILE_DOC: &str = "Low-level file object. Supports reading and writing.\n\
       It is used instead of a regular file object for streaming\n\
       access.\n    ";

pub(super) const STREAM_DOC: &str = "Class that serves as an adapter between TarFile and\n\
       a stream-like object.  The stream-like object only\n\
       needs to have a read() or write() method that works with bytes,\n\
       and the method is accessed blockwise.\n\
       Use of gzip or bzip2 compression is possible.\n\
       A stream-like object could be for example: sys.stdin.buffer,\n\
       sys.stdout.buffer, a socket, a tape device etc.\n\n\
       _Stream is intended to be used only internally.\n    ";

pub(super) const STREAMPROXY_DOC: &str = "Small proxy class that enables transparent compression\n\
       detection for the Stream interface (mode 'r|*').\n    ";

pub(super) const FILEINFILE_DOC: &str = "A thin wrapper around an existing file object that\n\
       provides a part of its data as an individual file\n\
       object.\n    ";

pub(super) const TARINFO_DOC: &str = "Informational class which holds the details about an\n\
       archive member given by a tar header block.\n\
       TarInfo objects are returned by TarFile.getmember(),\n\
       TarFile.getmembers() and TarFile.gettarinfo() and are\n\
       usually created internally.\n    ";

pub(super) const TARFILE_DOC: &str =
    "The TarFile Class provides an interface to tar archives.\n    ";

/// The docstring of a native `tarfile` callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let key = registry_key.strip_prefix("tarfile.")?;
    let doc = match key {
        "stn" => Some("Convert a string to a null-terminated bytes object.\n    "),
        "nts" => Some("Convert a null-terminated bytes object to a string.\n    "),
        "nti" => Some("Convert a number field to a python number.\n    "),
        "itn" => Some("Convert a python number to a number field.\n    "),
        "calc_chksums" => Some(
            "Calculate the checksum for a member's header by summing up all\n\
       characters except for the chksum field which is treated as if\n\
       it was filled with spaces. According to the GNU tar sources,\n\
       some tars (Sun and NeXT) calculate chksum with signed char,\n\
       which will be different if there are chars in the buffer with\n\
       the high bit set. So we calculate two checksums, unsigned and\n\
       signed.\n    ",
        ),
        "copyfileobj" => Some(
            "Copy length bytes from fileobj src to fileobj dst.\n\
       If length is None, copy the entire content.\n    ",
        ),
        "is_tarfile" => Some(
            "Return True if name points to a tar archive that we\n\
       are able to handle, else return False.\n\n\
       'name' should be a string, file, or file-like object.\n    ",
        ),
        "TarInfo.__init__" => Some(
            "Construct a TarInfo object. name is the optional name\n\
           of the member.\n        ",
        ),
        "TarInfo.replace" => {
            Some("Return a deep copy of self with the given attributes replaced.\n        ")
        }
        "TarInfo.get_info" => Some("Return the TarInfo's attributes as a dictionary.\n        "),
        "TarInfo.tobuf" => Some("Return a tar header as a string of 512 byte blocks.\n        "),
        "TarInfo.create_ustar_header" => {
            Some("Return the object as a ustar header block.\n        ")
        }
        "TarInfo.create_gnu_header" => {
            Some("Return the object as a GNU header block sequence.\n        ")
        }
        "TarInfo.create_pax_header" => Some(
            "Return the object as a ustar header block. If it cannot be\n\
           represented this way, prepend a pax extended header sequence\n\
           with supplement information.\n        ",
        ),
        "TarInfo.create_pax_global_header" => {
            Some("Return the object as a pax global header block sequence.\n        ")
        }
        "TarInfo.frombuf" => {
            Some("Construct a TarInfo object from a 512 byte bytes object.\n        ")
        }
        "TarInfo.fromtarfile" => Some(
            "Return the next TarInfo object from TarFile object\n           tarfile.\n        ",
        ),
        "TarInfo.isreg" => Some("Return True if the Tarinfo object is a regular file."),
        "TarInfo.isfile" => Some("Return True if the Tarinfo object is a regular file."),
        "TarInfo.isdir" => Some("Return True if it is a directory."),
        "TarInfo.issym" => Some("Return True if it is a symbolic link."),
        "TarInfo.islnk" => Some("Return True if it is a hard link."),
        "TarInfo.ischr" => Some("Return True if it is a character device."),
        "TarInfo.isblk" => Some("Return True if it is a block device."),
        "TarInfo.isfifo" => Some("Return True if it is a FIFO."),
        "TarInfo.isdev" => {
            Some("Return True if it is one of character device, block device or FIFO.")
        }
        "TarFile.__init__" => Some(
            "Open an (uncompressed) tar archive `name'. `mode' is either 'r' to\n\
           read from an existing archive, 'a' to append data to an existing\n\
           file or 'w' to create a new file overwriting an existing one. `mode'\n\
           defaults to 'r'.\n\
           If `fileobj' is given, it is used for reading or writing data. If it\n\
           can be determined, `mode' is overridden by `fileobj's mode.\n\
           `fileobj' is not closed, when TarFile is closed.\n        ",
        ),
        "TarFile.open" => Some(
            "Open a tar archive for reading, writing or appending. Return\n\
           an appropriate TarFile class.\n        ",
        ),
        "TarFile.taropen" => {
            Some("Open uncompressed tar archive name for reading or writing.\n        ")
        }
        "TarFile.gzopen" => Some(
            "Open gzip compressed tar archive name for reading or writing.\n\
           Appending is not allowed.\n        ",
        ),
        "TarFile.bz2open" => Some(
            "Open bzip2 compressed tar archive name for reading or writing.\n\
           Appending is not allowed.\n        ",
        ),
        "TarFile.xzopen" => Some(
            "Open lzma compressed tar archive name for reading or writing.\n\
           Appending is not allowed.\n        ",
        ),
        "TarFile.close" => Some(
            "Close the TarFile. In write-mode, two finishing zero blocks are\n\
           appended to the archive.\n        ",
        ),
        "TarFile.getmember" => Some(
            "Return a TarInfo object for member `name'. If `name' can not be\n\
           found in the archive, KeyError is raised. If a member occurs more\n\
           than once in the archive, its last occurrence is assumed to be the\n\
           most up-to-date version.\n        ",
        ),
        "TarFile.getmembers" => Some(
            "Return the members of the archive as a list of TarInfo objects. The\n\
           list has the same order as the members in the archive.\n        ",
        ),
        "TarFile.getnames" => Some(
            "Return the members of the archive as a list of their names. It has\n\
           the same order as the list returned by getmembers().\n        ",
        ),
        "TarFile.gettarinfo" => Some(
            "Create a TarInfo object from the result of os.stat or equivalent\n\
           on an existing file. The file is either named by `name', or\n\
           specified as a file object `fileobj' with a file descriptor. If\n\
           given, `arcname' specifies an alternative name for the file in the\n\
           archive, otherwise, the name is taken from the 'name' attribute of\n\
           'fileobj', or the 'name' argument. The name should be a text\n\
           string.\n        ",
        ),
        "TarFile.list" => Some(
            "Print a table of contents to sys.stdout. If `verbose' is False, only\n\
           the names of the members are printed. If it is True, an `ls -l'-like\n\
           output is produced. `members' is optional and must be a subset of the\n\
           list returned by getmembers().\n        ",
        ),
        "TarFile.add" => Some(
            "Add the file `name' to the archive. `name' may be any type of file\n\
           (directory, fifo, symbolic link, etc.). If given, `arcname'\n\
           specifies an alternative name for the file in the archive.\n\
           Directories are added recursively by default. This can be avoided by\n\
           setting `recursive' to False. `filter' is a function\n\
           that expects a TarInfo object argument and returns the changed\n\
           TarInfo object, if it returns None the TarInfo object will be\n\
           excluded from the archive.\n        ",
        ),
        "TarFile.addfile" => Some(
            "Add the TarInfo object `tarinfo' to the archive. If `fileobj' is\n\
           given, it should be a binary file, and tarinfo.size bytes are read\n\
           from it and added to the archive. You can create TarInfo objects\n\
           directly, or by using gettarinfo().\n        ",
        ),
        "TarFile.extractall" => Some(
            "Extract all members from the archive to the current working\n\
           directory and set owner, modification time and permissions on\n\
           directories afterwards. `path' specifies a different directory\n\
           to extract to. `members' is optional and must be a subset of the\n\
           list returned by getmembers(). If `numeric_owner` is True, only\n\
           the numbers for user/group names are used and not the names.\n\n\
           The `filter` function will be called on each member just\n\
           before extraction.\n\
           It can return a changed TarInfo or None to skip the member.\n\
           String names of common filters are accepted.\n        ",
        ),
        "TarFile.extract" => Some(
            "Extract a member from the archive to the current working directory,\n\
           using its full name. Its file information is extracted as accurately\n\
           as possible. `member' may be a filename or a TarInfo object. You can\n\
           specify a different directory using `path'. File attributes (owner,\n\
           mtime, mode) are set unless `set_attrs' is False. If `numeric_owner`\n\
           is True, only the numbers for user/group names are used and not\n\
           the names.\n\n\
           The `filter` function will be called before extraction.\n\
           It can return a changed TarInfo or None to skip the member.\n\
           String names of common filters are accepted.\n        ",
        ),
        "TarFile.extractfile" => Some(
            "Extract a member from the archive as a file object. `member' may be\n\
           a filename or a TarInfo object. If `member' is a regular file or\n\
           a link, an io.BufferedReader object is returned. For all other\n\
           existing members, None is returned. If `member' does not appear\n\
           in the archive, KeyError is raised.\n        ",
        ),
        "TarFile.next" => Some(
            "Return the next member of the archive as a TarInfo object, when\n\
           TarFile is opened for reading. Return None if there is no more\n\
           available.\n        ",
        ),
        "TarFile.__iter__" => Some("Provide an iterator object.\n        "),
        "fully_trusted_filter" | "tar_filter" | "data_filter" | "main" => None,
        _ => return None,
    };
    Some(doc)
}
