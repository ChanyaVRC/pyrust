//! What a `compile()` result was built from, so a marshalled code object can
//! be rebuilt in another process (#4345).
//!
//! A `co_code` is an opaque token into a per-process registry of compiled
//! bodies, so a second process cannot resolve it.  `marshal.dumps` therefore
//! appends this payload to the token and `marshal.loads` compiles it again
//! when the registry has no match.  The compiler is deterministic, so the
//! rebuilt body equals the original.

use super::CodeMode;

/// Marks (and versions) the payload after the 16-byte `co_code` token.
pub(crate) const PAYLOAD_MAGIC: &[u8; 6] = b"PRSRC\x01";

/// The inputs `compile()` fed to the compiler after validating its arguments.
#[derive(PartialEq)]
pub(crate) struct CompileOrigin {
    /// Source text; for an `ast` tree, the tree unparsed (names the lexer
    /// cannot spell are encoded, see `lexer::encode_synthetic_name`).
    pub(crate) source: String,
    pub(crate) filename: String,
    pub(crate) mode: CodeMode,
    /// `compile()` flags, with the caller's inherited `__future__` bits.
    pub(crate) flags: i64,
    pub(crate) optimize: u8,
    /// `source` came from an `ast` tree and holds encoded names.
    pub(crate) synthetic_names: bool,
    /// Source `lineno` of each line of `source` (`ast` input only).
    pub(crate) line_remap: Option<Vec<u32>>,
    /// Per-statement `lineno`s read from an `ast` tree.
    pub(crate) ast_linenos: Vec<u32>,
}

fn mode_byte(mode: CodeMode) -> u8 {
    match mode {
        CodeMode::Exec => 0,
        CodeMode::Eval => 1,
        CodeMode::Single => 2,
    }
}

fn put_u32s(out: &mut Vec<u8>, values: &[u32]) -> Option<()> {
    out.extend_from_slice(&u32::try_from(values.len()).ok()?.to_le_bytes());
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    Some(())
}

impl CompileOrigin {
    /// The payload `marshal.dumps` appends to the `co_code` token; `None` when
    /// something does not fit its fixed-width fields (the code then marshals
    /// without a payload, as before).  `filename` travels in the marshal
    /// stream instead.
    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(PAYLOAD_MAGIC.len() + 16 + self.source.len());
        out.extend_from_slice(PAYLOAD_MAGIC);
        out.push(mode_byte(self.mode));
        out.push(u8::from(self.synthetic_names));
        out.push(self.optimize);
        out.extend_from_slice(&u32::try_from(self.flags).ok()?.to_le_bytes());
        out.extend_from_slice(&u32::try_from(self.source.len()).ok()?.to_le_bytes());
        out.extend_from_slice(self.source.as_bytes());
        put_u32s(&mut out, &self.ast_linenos)?;
        out.push(u8::from(self.line_remap.is_some()));
        put_u32s(&mut out, self.line_remap.as_deref().unwrap_or_default())?;
        Some(out)
    }

    /// Parse a payload written by [`encode`](Self::encode).  Every length is
    /// checked against the bytes left, so damaged input yields `None`.
    pub(crate) fn decode(payload: &[u8], filename: String) -> Option<Self> {
        let mut cur = Cursor(payload.strip_prefix(PAYLOAD_MAGIC.as_slice())?);
        let mode = match cur.u8()? {
            0 => CodeMode::Exec,
            1 => CodeMode::Eval,
            2 => CodeMode::Single,
            _ => return None,
        };
        let synthetic_names = match cur.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let optimize = cur.u8()?;
        let flags = i64::from(cur.u32()?);
        let source_len = cur.u32()? as usize;
        let source = String::from_utf8(cur.take(source_len)?.to_vec()).ok()?;
        let ast_linenos = cur.u32s()?;
        let has_remap = cur.u8()?;
        let remap = cur.u32s()?;
        let line_remap = match has_remap {
            0 if remap.is_empty() => None,
            1 => Some(remap),
            _ => return None,
        };
        if !cur.0.is_empty() {
            return None;
        }
        Some(Self {
            source,
            filename,
            mode,
            flags,
            optimize,
            synthetic_names,
            line_remap,
            ast_linenos,
        })
    }
}

/// Bounds-checked reader over the payload.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u32s(&mut self) -> Option<Vec<u32>> {
        let count = self.u32()? as usize;
        let bytes = self.take(count.checked_mul(4)?)?;
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> CompileOrigin {
        CompileOrigin {
            source: "x = 1\n".to_owned(),
            filename: "m.py".to_owned(),
            mode: CodeMode::Single,
            flags: 0x100_0000,
            optimize: 2,
            synthetic_names: true,
            line_remap: Some(vec![7, 9]),
            ast_linenos: vec![7],
        }
    }

    #[test]
    fn payload_round_trips() {
        let encoded = sample().encode().expect("fits");
        let back = CompileOrigin::decode(&encoded, "m.py".to_owned()).expect("decodes");
        assert_eq!(back.source, "x = 1\n");
        assert_eq!(back.mode, CodeMode::Single);
        assert_eq!(back.flags, 0x100_0000);
        assert_eq!(back.optimize, 2);
        assert!(back.synthetic_names);
        assert_eq!(back.line_remap, Some(vec![7, 9]));
        assert_eq!(back.ast_linenos, vec![7]);
    }

    #[test]
    fn damaged_payload_is_rejected_without_panicking() {
        let encoded = sample().encode().expect("fits");
        for cut in 0..encoded.len() {
            assert!(CompileOrigin::decode(&encoded[..cut], String::new()).is_none());
        }
        let mut extra = encoded.clone();
        extra.push(0);
        assert!(CompileOrigin::decode(&extra, String::new()).is_none());
        // A count far beyond the bytes present must not allocate or overflow.
        let mut huge = encoded;
        let count_at = PAYLOAD_MAGIC.len() + 3 + 4 + 4 + 6;
        huge[count_at..count_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(CompileOrigin::decode(&huge, String::new()).is_none());
    }
}
