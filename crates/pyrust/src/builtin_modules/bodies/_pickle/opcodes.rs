//! The pickle opcodes (`enum opcode` in `Modules/_pickle.c`).

pub(crate) const MARK: u8 = b'(';
pub(crate) const STOP: u8 = b'.';
pub(crate) const POP: u8 = b'0';
pub(crate) const POP_MARK: u8 = b'1';
pub(crate) const DUP: u8 = b'2';
pub(crate) const FLOAT: u8 = b'F';
pub(crate) const INT: u8 = b'I';
pub(crate) const BININT: u8 = b'J';
pub(crate) const BININT1: u8 = b'K';
pub(crate) const LONG: u8 = b'L';
pub(crate) const BININT2: u8 = b'M';
pub(crate) const NONE: u8 = b'N';
pub(crate) const PERSID: u8 = b'P';
pub(crate) const BINPERSID: u8 = b'Q';
pub(crate) const REDUCE: u8 = b'R';
pub(crate) const STRING: u8 = b'S';
pub(crate) const BINSTRING: u8 = b'T';
pub(crate) const SHORT_BINSTRING: u8 = b'U';
pub(crate) const UNICODE: u8 = b'V';
pub(crate) const BINUNICODE: u8 = b'X';
pub(crate) const APPEND: u8 = b'a';
pub(crate) const BUILD: u8 = b'b';
pub(crate) const GLOBAL: u8 = b'c';
pub(crate) const DICT: u8 = b'd';
pub(crate) const EMPTY_DICT: u8 = b'}';
pub(crate) const APPENDS: u8 = b'e';
pub(crate) const GET: u8 = b'g';
pub(crate) const BINGET: u8 = b'h';
pub(crate) const INST: u8 = b'i';
pub(crate) const LONG_BINGET: u8 = b'j';
pub(crate) const LIST: u8 = b'l';
pub(crate) const EMPTY_LIST: u8 = b']';
pub(crate) const OBJ: u8 = b'o';
pub(crate) const PUT: u8 = b'p';
pub(crate) const BINPUT: u8 = b'q';
pub(crate) const LONG_BINPUT: u8 = b'r';
pub(crate) const SETITEM: u8 = b's';
pub(crate) const TUPLE: u8 = b't';
pub(crate) const EMPTY_TUPLE: u8 = b')';
pub(crate) const SETITEMS: u8 = b'u';
pub(crate) const BINFLOAT: u8 = b'G';

// Protocol 2.
pub(crate) const PROTO: u8 = 0x80;
pub(crate) const NEWOBJ: u8 = 0x81;
pub(crate) const EXT1: u8 = 0x82;
pub(crate) const EXT2: u8 = 0x83;
pub(crate) const EXT4: u8 = 0x84;
pub(crate) const TUPLE1: u8 = 0x85;
pub(crate) const TUPLE2: u8 = 0x86;
pub(crate) const TUPLE3: u8 = 0x87;
pub(crate) const NEWTRUE: u8 = 0x88;
pub(crate) const NEWFALSE: u8 = 0x89;
pub(crate) const LONG1: u8 = 0x8a;
pub(crate) const LONG4: u8 = 0x8b;

// Protocol 3.
pub(crate) const BINBYTES: u8 = b'B';
pub(crate) const SHORT_BINBYTES: u8 = b'C';

// Protocol 4.
pub(crate) const SHORT_BINUNICODE: u8 = 0x8c;
pub(crate) const BINUNICODE8: u8 = 0x8d;
pub(crate) const BINBYTES8: u8 = 0x8e;
pub(crate) const EMPTY_SET: u8 = 0x8f;
pub(crate) const ADDITEMS: u8 = 0x90;
pub(crate) const FROZENSET: u8 = 0x91;
pub(crate) const NEWOBJ_EX: u8 = 0x92;
pub(crate) const STACK_GLOBAL: u8 = 0x93;
pub(crate) const MEMOIZE: u8 = 0x94;
pub(crate) const FRAME: u8 = 0x95;

// Protocol 5.
pub(crate) const BYTEARRAY8: u8 = 0x96;
pub(crate) const NEXT_BUFFER: u8 = 0x97;
pub(crate) const READONLY_BUFFER: u8 = 0x98;

/// `HIGHEST_PROTOCOL`.
pub(crate) const HIGHEST_PROTOCOL: i64 = 5;
/// `DEFAULT_PROTOCOL`.
pub(crate) const DEFAULT_PROTOCOL: i64 = 4;

/// `BATCHSIZE`: items per `APPENDS` / `SETITEMS` / `ADDITEMS` batch.
pub(crate) const BATCHSIZE: usize = 1000;
/// `FAST_NESTING_LIMIT`: `fast` mode starts tracking cycles past this depth.
pub(crate) const FAST_NESTING_LIMIT: i64 = 50;
/// `FRAME_SIZE_MIN`: smaller frames are not emitted.
pub(crate) const FRAME_SIZE_MIN: usize = 4;
/// `FRAME_SIZE_TARGET`: a frame is committed once it reaches this size.
pub(crate) const FRAME_SIZE_TARGET: usize = 64 * 1024;
/// `FRAME_HEADER_SIZE`: the `FRAME` opcode and its 8-byte length.
pub(crate) const FRAME_HEADER_SIZE: usize = 9;

/// Every opcode as `(name, byte)` (plus the `TRUE` / `FALSE` pseudo-opcodes
/// of protocol 0), for `pickle`'s module constants.
pub(crate) const NAMED: &[(&str, &[u8])] = &[
    ("MARK", b"("),
    ("STOP", b"."),
    ("POP", b"0"),
    ("POP_MARK", b"1"),
    ("DUP", b"2"),
    ("FLOAT", b"F"),
    ("INT", b"I"),
    ("BININT", b"J"),
    ("BININT1", b"K"),
    ("LONG", b"L"),
    ("BININT2", b"M"),
    ("NONE", b"N"),
    ("PERSID", b"P"),
    ("BINPERSID", b"Q"),
    ("REDUCE", b"R"),
    ("STRING", b"S"),
    ("BINSTRING", b"T"),
    ("SHORT_BINSTRING", b"U"),
    ("UNICODE", b"V"),
    ("BINUNICODE", b"X"),
    ("APPEND", b"a"),
    ("BUILD", b"b"),
    ("GLOBAL", b"c"),
    ("DICT", b"d"),
    ("EMPTY_DICT", b"}"),
    ("APPENDS", b"e"),
    ("GET", b"g"),
    ("BINGET", b"h"),
    ("INST", b"i"),
    ("LONG_BINGET", b"j"),
    ("LIST", b"l"),
    ("EMPTY_LIST", b"]"),
    ("OBJ", b"o"),
    ("PUT", b"p"),
    ("BINPUT", b"q"),
    ("LONG_BINPUT", b"r"),
    ("SETITEM", b"s"),
    ("TUPLE", b"t"),
    ("EMPTY_TUPLE", b")"),
    ("SETITEMS", b"u"),
    ("BINFLOAT", b"G"),
    ("TRUE", b"I01\n"),
    ("FALSE", b"I00\n"),
    ("PROTO", b"\x80"),
    ("NEWOBJ", b"\x81"),
    ("EXT1", b"\x82"),
    ("EXT2", b"\x83"),
    ("EXT4", b"\x84"),
    ("TUPLE1", b"\x85"),
    ("TUPLE2", b"\x86"),
    ("TUPLE3", b"\x87"),
    ("NEWTRUE", b"\x88"),
    ("NEWFALSE", b"\x89"),
    ("LONG1", b"\x8a"),
    ("LONG4", b"\x8b"),
    ("BINBYTES", b"B"),
    ("SHORT_BINBYTES", b"C"),
    ("SHORT_BINUNICODE", b"\x8c"),
    ("BINUNICODE8", b"\x8d"),
    ("BINBYTES8", b"\x8e"),
    ("EMPTY_SET", b"\x8f"),
    ("ADDITEMS", b"\x90"),
    ("FROZENSET", b"\x91"),
    ("NEWOBJ_EX", b"\x92"),
    ("STACK_GLOBAL", b"\x93"),
    ("MEMOIZE", b"\x94"),
    ("FRAME", b"\x95"),
    ("BYTEARRAY8", b"\x96"),
    ("NEXT_BUFFER", b"\x97"),
    ("READONLY_BUFFER", b"\x98"),
];
