fn lex_ident_or_keyword(chars: &[char], start: usize) -> (Token, usize) {
    let mut pos = start;
    let mut all_ascii = true;
    while let Some(&c) = chars.get(pos) {
        if c.is_ascii_alphanumeric() || c == '_' {
            pos += 1;
        } else if c.is_alphabetic() {
            all_ascii = false;
            pos += 1;
        } else {
            break;
        }
    }

    let mut stack_buf = [0u8; 64];
    let heap_buf: String;
    let text: &str = if all_ascii && pos - start <= stack_buf.len() {
        for (slot, &c) in stack_buf.iter_mut().zip(&chars[start..pos]) {
            *slot = c as u8;
        }
        // SAFETY: every character in `chars[start..pos]` was verified ASCII above.
        std::str::from_utf8(&stack_buf[..pos - start]).expect("ASCII identifier is valid UTF-8")
    } else {
        heap_buf = chars[start..pos].iter().collect();
        heap_buf.as_str()
    };

    let tok = match text {
        "and" => Token::And,
        "or" => Token::Or,
        "not" => Token::Not,
        "if" => Token::If,
        "elif" => Token::Elif,
        "else" => Token::Else,
        "while" => Token::While,
        "for" => Token::For,
        "in" => Token::In,
        "def" => Token::Def,
        "class" => Token::Class,
        "try" => Token::Try,
        "except" => Token::Except,
        "finally" => Token::Finally,
        "raise" => Token::Raise,
        "as" => Token::As,
        "import" => Token::Import,
        "from" => Token::From,
        "global" => Token::Global,
        "nonlocal" => Token::Nonlocal,
        "return" => Token::Return,
        "yield" => Token::Yield,
        "break" => Token::Break,
        "continue" => Token::Continue,
        "pass" => Token::Pass,
        "del" => Token::Del,
        "assert" => Token::Assert,
        "lambda" => Token::Lambda,
        "with" => Token::With,
        "is" => Token::Is,
        "True" => Token::True,
        "False" => Token::False,
        "None" => Token::None,
        _ => Token::Ident(pyrust_core::Symbol::intern(text)),
    };

    (tok, pos)
}

const SYNTHETIC_NAME_PREFIX: &str = "__pyrust_synth_";

pyrust_core::gil_local! {
    /// Armed by `compile(ast_object)` just before it parses the tree's unparsed
    /// text; the next parse consumes it (see `decode_synthetic_names`).
    static SYNTHETIC_NAMES_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Make the next source parse restore names spelled by `encode_synthetic_name`.
pub(crate) fn arm_synthetic_names(armed: bool) {
    SYNTHETIC_NAMES_ARMED.with(|flag| flag.set(armed));
}

/// Read and clear the arm, before anything (a lexer error, a warning hook that
/// compiles source) can leave it set for an unrelated parse.
pub(crate) fn take_synthetic_names_arm() -> bool {
    SYNTHETIC_NAMES_ARMED.with(|flag| flag.replace(false))
}

pyrust_core::gil_local! {
    /// Armed by `compile(ast_object)`: the source `lineno` of every line of the
    /// unparsed text, applied to the next parse's token lines by `remap_lines`.
    static LINE_REMAP: std::cell::RefCell<Option<Vec<u32>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn arm_line_remap(map: Option<Vec<u32>>) {
    LINE_REMAP.with(|slot| *slot.borrow_mut() = map);
}

/// Read and clear the arm, like `take_synthetic_names_arm`.
pub(crate) fn take_line_remap_arm() -> Option<Vec<u32>> {
    LINE_REMAP.with(|slot| slot.borrow_mut().take())
}

/// Replace physical line numbers (1-based) by the `map` entry for that line.
pub(crate) fn remap_lines<'a>(lines: impl IntoIterator<Item = &'a mut u32>, map: &[u32]) {
    for line in lines {
        if let Some(&source_line) = line.checked_sub(1).and_then(|i| map.get(i as usize)) {
            *line = source_line;
        }
    }
}

/// Spell a (dotted) name taken from an AST object so the unparsed source still
/// lexes: CPython's compiler takes any `str` (`pytest` binds `@py_builtins`),
/// so each segment that is not a plain identifier becomes the prefix plus its
/// UTF-8 hex.  Real source text never goes through this, so it still rejects them.
pub(crate) fn encode_synthetic_name(name: &str) -> String {
    let plain = |seg: &str| {
        seg == "*"
            || (seg.starts_with(|c: char| c == '_' || c.is_alphabetic())
                && seg.chars().all(|c| c == '_' || c.is_alphanumeric())
                && !seg.starts_with(SYNTHETIC_NAME_PREFIX))
    };
    let mut out = String::with_capacity(name.len());
    for (i, seg) in name.split('.').enumerate() {
        if i > 0 {
            out.push('.');
        }
        if plain(seg) {
            out.push_str(seg);
        } else {
            out.push_str(SYNTHETIC_NAME_PREFIX);
            for byte in seg.bytes() {
                out.push_str(&format!("{byte:02x}"));
            }
        }
    }
    out
}

/// Undo `encode_synthetic_name` on the identifier tokens of a parse that
/// `arm_synthetic_names` armed.
pub(crate) fn decode_synthetic_names(tokens: &mut [Token]) {
    for tok in tokens {
        let Token::Ident(sym) = tok else { continue };
        let Some(hex) = sym.as_str().strip_prefix(SYNTHETIC_NAME_PREFIX) else {
            continue;
        };
        let bytes: Option<Vec<u8>> = (0..hex.len())
            .step_by(2)
            .map(|i| {
                hex.get(i..i + 2)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
            })
            .collect();
        if let Some(name) = bytes.and_then(|b| String::from_utf8(b).ok()) {
            *sym = pyrust_core::Symbol::intern(&name);
        }
    }
}
