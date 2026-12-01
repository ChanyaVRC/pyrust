//! CPython 3.12.3 docstrings for the native `zipfile` module.

pub(super) const MODULE_DOC: &str =
    "\nRead and write ZIP files.\n\nXXX references to utf-8 need further investigation.\n";

pub(super) const LARGEZIPFILE_DOC: &str = "\n    Raised when writing a zipfile, the zipfile requires ZIP64 extensions\n    and those extensions are disabled.\n    ";

pub(super) const ZIPINFO_DOC: &str =
    "Class with attributes describing each file in the ZIP archive.";

pub(super) const ZIPEXTFILE_DOC: &str =
    "File-like object for reading an archive member.\n       Is returned by ZipFile.open().\n    ";

pub(super) const ZIPFILE_DOC: &str = " Class with methods to open, read, write, close, list zip files.\n\n    z = ZipFile(file, mode=\"r\", compression=ZIP_STORED, allowZip64=True,\n                compresslevel=None)\n\n    file: Either the path to the file, or a file-like object.\n          If it is a path, the file will be opened and closed by ZipFile.\n    mode: The mode can be either read 'r', write 'w', exclusive create 'x',\n          or append 'a'.\n    compression: ZIP_STORED (no compression), ZIP_DEFLATED (requires zlib),\n                 ZIP_BZIP2 (requires bz2) or ZIP_LZMA (requires lzma).\n    allowZip64: if True ZipFile will create files with ZIP64 extensions when\n                needed, otherwise it will raise an exception when this would\n                be necessary.\n    compresslevel: None (default for the given compression type) or an integer\n                   specifying the level to pass to the compressor.\n                   When using ZIP_STORED or ZIP_LZMA this keyword has no effect.\n                   When using ZIP_DEFLATED integers 0 through 9 are accepted.\n                   When using ZIP_BZIP2 integers 1 through 9 are accepted.\n\n    ";

pub(super) const PYZIPFILE_DOC: &str =
    "Class to create ZIP archives with Python library files and packages.";

pub(super) const COMPLETEDIRS_DOC: &str = "\n    A ZipFile subclass that ensures that implied directories\n    are always included in the namelist.\n    ";

pub(super) const FASTLOOKUP_DOC: &str =
    "\n    ZipFile subclass to ensure implicit\n    dirs exist and are resolved rapidly.\n    ";

pub(super) const PATH_DOC: &str = "\n    A pathlib-compatible interface for zip files.\n    ";

/// Lookup table for `native_callable_doc` (`zipfile.<name>`).
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let short = registry_key.strip_prefix("zipfile.")?;
    let doc = match short {
        "is_zipfile" => Some(
            "Quickly see if a file is a ZIP file by checking the magic number.\n\n    The filename argument may be a file or file-like object too.\n    ",
        ),
        "_EndRecData" => Some(
            "Return data from the \"End of Central Directory\" record, or None.\n\n    The data is a list of the nine items in the ZIP \"End of central dir\"\n    record followed by a tenth item, the file seek offset of this record.",
        ),
        "ZipInfo.FileHeader" => Some(
            "Return the per-file header as a bytes object.\n\n        When the optional zip64 arg is None rather than a bool, we will\n        decide based upon the file_size and compress_size, if known,\n        False otherwise.\n        ",
        ),
        "ZipInfo.from_file" => Some(
            "Construct an appropriate ZipInfo for a file on the filesystem.\n\n        filename should be the path to a file or directory on the filesystem.\n\n        arcname is the name which it will have within the archive (by default,\n        this will be the same as filename, but without a drive letter and with\n        leading path separators removed).\n        ",
        ),
        "ZipInfo.is_dir" => Some("Return True if this archive member is a directory."),
        "ZipExtFile.readline" => Some(
            "Read and return a line from the stream.\n\n        If limit is specified, at most limit bytes will be read.\n        ",
        ),
        "ZipExtFile.peek" => Some("Returns buffered bytes without advancing the position."),
        "ZipExtFile.read" => Some(
            "Read and return up to n bytes.\n        If the argument is omitted, None, or negative, data is read and returned until EOF is reached.\n        ",
        ),
        "ZipExtFile.read1" => Some("Read up to n bytes with at most one read() system call."),
        "ZipFile.__init__" => Some(
            "Open the ZIP file with mode read 'r', write 'w', exclusive create 'x',\n        or append 'a'.",
        ),
        "ZipFile._RealGetContents" => Some("Read in the table of contents for the ZIP file."),
        "ZipFile.namelist" => Some("Return a list of file names in the archive."),
        "ZipFile.infolist" => {
            Some("Return a list of class ZipInfo instances for files in the\n        archive.")
        }
        "ZipFile.printdir" => Some("Print a table of contents for the zip file."),
        "ZipFile.testzip" => Some(
            "Read all the files and check the CRC.\n\n        Return None if all files could be read successfully, or the name\n        of the offending file otherwise.",
        ),
        "ZipFile.getinfo" => Some("Return the instance of ZipInfo given 'name'."),
        "ZipFile.setpassword" => Some("Set default password for encrypted files."),
        "ZipFile.comment" => Some("The comment text associated with the ZIP file."),
        "ZipFile.read" => Some(
            "Return file bytes for name. 'pwd' is the password to decrypt\n        encrypted files.",
        ),
        "ZipFile.open" => Some(
            "Return file-like object for 'name'.\n\n        name is a string for the file name within the ZIP file, or a ZipInfo\n        object.\n\n        mode should be 'r' to read a file already in the ZIP file, or 'w' to\n        write to a file newly added to the archive.\n\n        pwd is the password to decrypt files (only used for reading).\n        ",
        ),
        "ZipFile.extract" => Some(
            "Extract a member from the archive to the current working directory,\n           using its full name. Its file information is extracted as accurately\n           as possible. `member' may be a filename or a ZipInfo object. You can\n           specify a different directory using `path'. You can specify the\n           password to decrypt the file using 'pwd'.\n        ",
        ),
        "ZipFile.extractall" => Some(
            "Extract all members from the archive to the current working\n           directory. `path' specifies a different directory to extract to.\n           `members' is optional and must be a subset of the list returned\n           by namelist(). You can specify the password to decrypt all files\n           using 'pwd'.\n        ",
        ),
        "ZipFile.write" => {
            Some("Put the bytes from filename into the archive under the name\n        arcname.")
        }
        "ZipFile.writestr" => Some(
            "Write a file into the archive.  The contents is 'data', which\n        may be either a 'str' or a 'bytes' instance; if it is a 'str',\n        it is encoded as UTF-8 first.\n        'zinfo_or_arcname' is either a ZipInfo instance or\n        the name of the file in the archive.",
        ),
        "ZipFile.mkdir" => Some("Creates a directory inside the zip archive."),
        "ZipFile.close" => {
            Some("Close the file, and for mode 'w', 'x' and 'a' write the ending\n        records.")
        }
        "PyZipFile.writepy" => Some(
            "Add all files from \"pathname\" to the ZIP archive.\n\n        If pathname is a package directory, search the directory and\n        all package subdirectories recursively for all *.py and enter\n        the modules into the archive.  If pathname is a plain\n        directory, listdir *.py and enter all modules.  Else, pathname\n        must be a Python *.py file and the module will be put into the\n        archive.  Added modules are always module.pyc.\n        This method will compile the module.py into module.pyc if\n        necessary.\n        If filterfunc(pathname) is given, it is called with every argument.\n        When it is False, the file or directory is skipped.\n        ",
        ),
        "Path.open" => Some(
            "Open this entry as text or binary following the semantics\n        of ``pathlib.Path.open()`` by passing arguments through\n        to io.TextIOWrapper().",
        ),
        "Path.is_symlink" => Some("Return whether this path is a symlink. Always false."),
        _ => return None,
    };
    Some(doc)
}
