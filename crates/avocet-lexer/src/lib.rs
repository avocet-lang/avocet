//! Avocet lexical analyzer (tokenizer) with exact byte spans and forbidden-syntax recovery.

pub mod token;

use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, Patch, SourceFile, SpanRole};
pub use token::{Token, TokenKind};

/// Output of lexing a source file.
#[derive(Clone, Debug)]
pub struct LexResult {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
    /// Spans of comments and the leading shebang, in source order (used by `avocet fmt`).
    pub comments: Vec<ByteSpan>,
}

/// Decodes the escape sequence after a `\` in a string literal. `rest` starts right after the
/// backslash; the result is the character and the number of bytes of `rest` it spans.
///
/// The escapes are `\n`, `\r`, `\t`, `\0`, `\"`, `\'`, `\\`, `\{`, `\}`, `\xHH` (an ASCII
/// character, `00`-`7F`) and `\u{H...}` (one to six hex digits naming a Unicode scalar value).
/// Any other escape is an error (`E1005`): its message is the `Err` value, and the `usize` is
/// the length of `rest` to skip.
pub fn decode_escape(rest: &str) -> Result<(char, usize), (String, usize)> {
    let Some(first) = rest.chars().next() else {
        return Err((
            "Incomplete escape sequence at the end of the string.".to_string(),
            0,
        ));
    };
    let simple = match first {
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        '0' => Some('\0'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '\\' => Some('\\'),
        '{' => Some('{'),
        '}' => Some('}'),
        _ => None,
    };
    if let Some(ch) = simple {
        return Ok((ch, 1));
    }
    match first {
        'x' => {
            let digits: String = rest[1..]
                .chars()
                .take_while(char::is_ascii_hexdigit)
                .take(2)
                .collect();
            let valid = digits.len() == 2;
            match u8::from_str_radix(&digits, 16) {
                Ok(byte) if valid && byte <= 0x7F => Ok((char::from(byte), 3)),
                Ok(_) if valid => Err((
                    format!(
                        "Escape '\\x{digits}' is out of range; '\\x' names an ASCII character \
                         (00-7F). Write a non-ASCII character as '\\u{{...}}'."
                    ),
                    3,
                )),
                _ => Err((
                    "Invalid '\\x' escape; expected two hex digits such as '\\x41'.".to_string(),
                    1 + digits.len(),
                )),
            }
        }
        'u' => {
            if !rest[1..].starts_with('{') {
                return Err((
                    "Invalid '\\u' escape; expected braces such as '\\u{AC00}'.".to_string(),
                    1,
                ));
            }
            let Some(close) = rest[2..]
                .find(['}', '"'])
                .filter(|&i| rest[2 + i..].starts_with('}'))
            else {
                return Err((
                    "Unclosed '\\u{' escape; expected '}' after the hex digits.".to_string(),
                    2,
                ));
            };
            let digits = &rest[2..2 + close];
            let len = 3 + close;
            let scalar = (1..=6)
                .contains(&digits.len())
                .then(|| u32::from_str_radix(digits, 16).ok())
                .flatten()
                .and_then(char::from_u32);
            scalar.map(|ch| (ch, len)).ok_or_else(|| {
                (
                    format!(
                        "Invalid '\\u{{{digits}}}' escape; expected one to six hex digits naming a \
                         Unicode scalar value (not a surrogate, at most 10FFFF)."
                    ),
                    len,
                )
            })
        }
        other => Err((
            format!(
                "Unknown escape '\\{other}'; supported escapes are \\n \\r \\t \\0 \\\" \\' \\\\ \\{{ \\}} \\xHH \\u{{...}}."
            ),
            other.len_utf8(),
        )),
    }
}

/// Returns the closing brace byte offset in the text after an opening interpolation brace.
pub fn interpolation_end(text: &str) -> Option<usize> {
    enum Frame {
        Expr(usize),
        String(&'static str),
    }

    let mut stack = vec![Frame::Expr(1)];
    let mut pos = 0;
    while let Some(ch) = text[pos..].chars().next() {
        let rest = &text[pos..];
        let frame = stack.last_mut().expect("interpolation frame");
        match frame {
            Frame::String(quote) if rest.starts_with(*quote) => {
                pos += quote.len();
                stack.pop();
            }
            Frame::String(quote) if *quote == "\"" && matches!(ch, '\n' | '\r') => {
                return None;
            }
            _ if ch == '\\' => {
                pos += 1;
                pos += text[pos..].chars().next().map_or(0, char::len_utf8);
            }
            Frame::String(_) if rest.starts_with("{{") => pos += 2,
            Frame::String(_) if ch == '{' => {
                stack.push(Frame::Expr(1));
                pos += 1;
            }
            Frame::Expr(_) if ch == '"' => {
                let quote = string_delimiter(rest);
                stack.push(Frame::String(quote));
                pos += quote.len();
            }
            Frame::Expr(_) if rest.starts_with("//") => {
                pos += rest.find(['\n', '\r']).unwrap_or(rest.len());
            }
            Frame::Expr(_) if rest.starts_with("/*") => pos += block_comment_end(rest)?,
            Frame::Expr(depth) if ch == '{' => {
                *depth += 1;
                pos += 1;
            }
            Frame::Expr(depth) if ch == '}' => {
                *depth -= 1;
                if *depth == 0 {
                    stack.pop();
                    if stack.is_empty() {
                        return Some(pos);
                    }
                }
                pos += 1;
            }
            _ => pos += ch.len_utf8(),
        }
    }
    None
}

// Returns the byte offset after a nested block comment opened at offset zero.
fn block_comment_end(text: &str) -> Option<usize> {
    let mut depth = 1;
    let mut pos = 2;
    while depth > 0 {
        pos += text[pos..].find(['/', '*'])?;
        let rest = &text[pos..];
        if rest.starts_with("/*") {
            depth += 1;
            pos += 2;
        } else if rest.starts_with("*/") {
            depth -= 1;
            pos += 2;
        } else {
            pos += 1;
        }
    }
    Some(pos)
}

/// The delimiter at the start of a quoted string token.
pub fn string_delimiter(text: &str) -> &'static str {
    if text.starts_with("\"\"\"") {
        "\"\"\""
    } else {
        "\""
    }
}

/// Tokenizes an Avocet source file without panicking on malformed input.
pub fn lex(source: &SourceFile) -> LexResult {
    lex_range(source, 0, source.content().len())
}

/// Tokenizes a byte sub-range `[start..end]` of `source`, preserving original `source` offsets.
pub fn lex_range(source: &SourceFile, start: usize, end: usize) -> LexResult {
    let mut lexer = Lexer::new_range(source, start, end);
    lexer.run();
    LexResult {
        tokens: lexer.tokens,
        diagnostics: lexer.diagnostics,
        comments: lexer.comments,
    }
}

struct Lexer<'a> {
    source: &'a SourceFile,
    text: &'a str,
    pos: usize,
    end: usize,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
    comments: Vec<ByteSpan>,
    saw_newline: bool,
}

impl<'a> Lexer<'a> {
    fn new_range(source: &'a SourceFile, start: usize, end: usize) -> Self {
        let len = source.content().len();
        let clamped_start = start.min(len);
        let clamped_end = end.min(len).max(clamped_start);
        Self {
            source,
            text: source.content(),
            pos: clamped_start,
            end: clamped_end,
            tokens: Vec::new(),
            diagnostics: Vec::new(),
            comments: Vec::new(),
            saw_newline: false,
        }
    }

    fn run(&mut self) {
        while !self.is_eof() {
            self.skip_whitespace_and_comments();
            if self.is_eof() {
                break;
            }
            self.next_token();
        }
        let eof_span = ByteSpan::point(self.end);
        self.push_token(TokenKind::Eof, eof_span);
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.end
    }

    fn peek(&self) -> Option<char> {
        self.text[self.pos..self.end].chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        let mut chars = self.text[self.pos..self.end].chars();
        chars.next()?;
        chars.next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn push_token(&mut self, kind: TokenKind, span: ByteSpan) {
        let leading_newline = self.saw_newline;
        self.saw_newline = false;
        self.tokens.push(Token {
            kind,
            span,
            leading_newline,
        });
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            while let Some(ch) = self.peek() {
                if ch == '\n' {
                    self.saw_newline = true;
                    self.bump();
                } else if ch.is_whitespace() {
                    self.bump();
                } else {
                    break;
                }
            }

            let shebang = self.pos == 0 && self.text[..self.end].starts_with("#!");
            if shebang || self.text[self.pos..self.end].starts_with("//") {
                let start = self.pos;
                self.pos += 2;
                while let Some(ch) = self.peek() {
                    if ch == '\n' {
                        break;
                    }
                    self.bump();
                }
                let line = &self.text[start..self.pos];
                let end = if shebang {
                    // Preserve whitespace in the directive. Exclude the CR of CRLF only.
                    start
                        + if self.peek() == Some('\n') {
                            line.strip_suffix('\r').unwrap_or(line).len()
                        } else {
                            line.len()
                        }
                } else {
                    start + line.trim_end().len()
                };
                self.comments.push(ByteSpan::new(start, end));
                continue;
            }

            // Nested block comment `/* ... */`
            if self.text[self.pos..self.end].starts_with("/*") {
                let start = self.pos;
                let end = block_comment_end(&self.text[start..self.end]);
                self.pos = end.map_or(self.end, |offset| start + offset);
                self.saw_newline |= self.text[start..self.pos].contains('\n');
                if end.is_none() {
                    let span = ByteSpan::new(start, self.pos);
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1003,
                            "Unterminated block comment; expected closing '*/'.",
                        )
                        .with_span(self.source.diagnostic_span(
                            span,
                            SpanRole::Primary,
                            Some("block comment starts here and is never closed".to_string()),
                            true,
                        ))
                        .build(),
                    );
                } else {
                    self.comments.push(ByteSpan::new(start, self.pos));
                }
                continue;
            }

            break;
        }
    }

    fn next_token(&mut self) {
        let start = self.pos;
        let Some(ch) = self.peek() else {
            return;
        };

        // Identifiers & Keywords
        if ch.is_alphabetic() || ch == '_' {
            self.lex_ident_or_keyword();
            return;
        }

        // Numbers
        if ch.is_ascii_digit() {
            self.lex_number();
            return;
        }

        // String literals
        if ch == '"' {
            self.lex_string();
            return;
        }

        // Punctuation, Operators, and Forbidden Patterns
        self.bump();
        match ch {
            '(' => self.push_token(TokenKind::LParen, ByteSpan::new(start, self.pos)),
            ')' => self.push_token(TokenKind::RParen, ByteSpan::new(start, self.pos)),
            '{' => self.push_token(TokenKind::LBrace, ByteSpan::new(start, self.pos)),
            '}' => self.push_token(TokenKind::RBrace, ByteSpan::new(start, self.pos)),
            '[' => self.push_token(TokenKind::LBracket, ByteSpan::new(start, self.pos)),
            ']' => self.push_token(TokenKind::RBracket, ByteSpan::new(start, self.pos)),
            ',' => self.push_token(TokenKind::Comma, ByteSpan::new(start, self.pos)),
            '.' => {
                if self.peek() == Some('.') {
                    self.bump();
                    self.push_token(TokenKind::DotDot, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Dot, ByteSpan::new(start, self.pos));
                }
            }
            '%' => {
                if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::PercentEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Percent, ByteSpan::new(start, self.pos));
                }
            }
            '@' => self.push_token(TokenKind::At, ByteSpan::new(start, self.pos)),

            ':' => {
                if self.peek() == Some(':') {
                    self.bump();
                    let span = ByteSpan::new(start, self.pos);
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1011,
                            "Path separator '::' is forbidden in Avocet; use '.' instead.",
                        )
                        .with_span(self.source.diagnostic_span(
                            span,
                            SpanRole::Primary,
                            Some("replace '::' with '.'".to_string()),
                            true,
                        ))
                        .with_patch(Patch {
                            patch_id: "p1".to_string(),
                            title: "Replace '::' with '.'".to_string(),
                            strategy: "replace_token".to_string(),
                            confidence: 0.99,
                            safe_auto_apply: true,
                            hint: None,
                            edits: vec![self.source.text_edit(span, ".")],
                        })
                        .build(),
                    );
                    // Recover by emitting `.`
                    self.push_token(TokenKind::Dot, span);
                } else {
                    self.push_token(TokenKind::Colon, ByteSpan::new(start, self.pos));
                }
            }

            ';' => {
                let span = ByteSpan::new(start, self.pos);
                self.diagnostics.push(
                    Diagnostic::builder(
                        ErrorCode::E1010,
                        "Semicolons are forbidden in Avocet; statements are separated by newlines.",
                    )
                    .with_span(self.source.diagnostic_span(
                        span,
                        SpanRole::Primary,
                        Some("remove forbidden ';'".to_string()),
                        true,
                    ))
                    .with_patch(Patch {
                        patch_id: "p1".to_string(),
                        title: "Remove forbidden semicolon ';'".to_string(),
                        strategy: "remove_token".to_string(),
                        confidence: 0.99,
                        safe_auto_apply: true,
                        hint: None,
                        edits: vec![self.source.text_edit(span, "")],
                    })
                    .build(),
                );
                // Do not push a token; treat semicolon as a soft separator for recovery.
            }

            '?' => {
                if self.peek() == Some('?') {
                    self.bump();
                    self.push_token(TokenKind::QuestionQuestion, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Question, ByteSpan::new(start, self.pos));
                }
            }

            '|' => {
                if self.peek() == Some('|') {
                    self.bump();
                    self.push_token(TokenKind::PipePipe, ByteSpan::new(start, self.pos));
                } else if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::PipeEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Pipe, ByteSpan::new(start, self.pos));
                }
            }

            '&' => {
                if self.peek() == Some('&') {
                    self.bump();
                    let span = ByteSpan::new(start, self.pos);
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1012,
                            "Logical operator '&&' is forbidden in Avocet; use 'and' instead.",
                        )
                        .with_span(self.source.diagnostic_span(
                            span,
                            SpanRole::Primary,
                            Some("replace '&&' with 'and'".to_string()),
                            true,
                        ))
                        .with_patch(Patch {
                            patch_id: "p1".to_string(),
                            title: "Replace '&&' with 'and'".to_string(),
                            strategy: "replace_token".to_string(),
                            confidence: 0.99,
                            safe_auto_apply: true,
                            hint: None,
                            edits: vec![self.source.text_edit(span, "and")],
                        })
                        .build(),
                    );
                    self.push_token(TokenKind::And, span);
                } else if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::AmpEq, ByteSpan::new(start, self.pos));
                } else if self.tokens.last().is_some_and(|prev| {
                    matches!(
                        prev.kind,
                        TokenKind::Ident(_)
                            | TokenKind::IntLit(_)
                            | TokenKind::FloatLit(_)
                            | TokenKind::StringLit(_)
                            | TokenKind::RParen
                            | TokenKind::RBracket
                            | TokenKind::True
                            | TokenKind::False
                            | TokenKind::None
                    )
                }) {
                    self.push_token(TokenKind::Amp, ByteSpan::new(start, self.pos));
                } else {
                    let span = ByteSpan::new(start, self.pos);
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1016,
                            "Reference operator '&' is forbidden in Avocet; use value params or 'mut' instead.",
                        )
                        .with_span(self.source.diagnostic_span(
                            span,
                            SpanRole::Primary,
                            Some("remove forbidden '&'".to_string()),
                            true,
                        ))
                        .with_patch(Patch {
                            patch_id: "p1".to_string(),
                            title: "Remove forbidden '&' reference prefix".to_string(),
                            strategy: "remove_token".to_string(),
                            confidence: 0.96,
                            safe_auto_apply: true,
                            hint: Some(
                                "Avocet passes read-only parameters by borrow automatically and uses 'mut' for in-place mutation."
                                    .to_string(),
                            ),
                            edits: vec![self.source.text_edit(span, "")],
                        })
                        .build(),
                    );
                }
            }

            '^' => {
                if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::CaretEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Caret, ByteSpan::new(start, self.pos));
                }
            }

            '~' => self.push_token(TokenKind::Tilde, ByteSpan::new(start, self.pos)),

            '\'' => {
                if self.peek().is_some_and(|c| c.is_alphabetic() || c == '_') {
                    while let Some(c) = self.peek() {
                        if c.is_alphanumeric() || c == '_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let span = ByteSpan::new(start, self.pos);
                    let lifetime = &self.text[start..self.pos];
                    let remove_end = if self.peek() == Some(' ') {
                        self.pos + 1
                    } else {
                        self.pos
                    };
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1016,
                            format!(
                                "Explicit lifetime '{lifetime}' is forbidden in Avocet; memory safety is guaranteed without lifetime annotations."
                            ),
                        )
                        .with_span(self.source.diagnostic_span(
                            span,
                            SpanRole::Primary,
                            Some(format!("remove forbidden lifetime '{lifetime}'")),
                            true,
                        ))
                        .with_patch(Patch {
                            patch_id: "p1".to_string(),
                            title: format!("Remove lifetime annotation '{lifetime}'"),
                            strategy: "remove_token".to_string(),
                            confidence: 0.96,
                            safe_auto_apply: true,
                            hint: None,
                            edits: vec![self.source.text_edit(ByteSpan::new(start, remove_end), "")],
                        })
                        .build(),
                    );
                } else {
                    let span = ByteSpan::new(start, self.pos);
                    self.diagnostics.push(
                        Diagnostic::builder(ErrorCode::E1001, "Unexpected character '\\''.")
                            .with_span(self.source.diagnostic_span(
                                span,
                                SpanRole::Primary,
                                Some("unexpected character '\\''".to_string()),
                                true,
                            ))
                            .build(),
                    );
                }
            }

            '!' => {
                if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::BangEq, ByteSpan::new(start, self.pos));
                } else {
                    let span = ByteSpan::new(start, self.pos);
                    let replacement = if self.peek().is_some_and(char::is_whitespace) {
                        "not"
                    } else {
                        "not "
                    };
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1012,
                            "Logical negation '!' is forbidden in Avocet; use 'not' instead.",
                        )
                        .with_span(self.source.diagnostic_span(
                            span,
                            SpanRole::Primary,
                            Some(format!("replace '!' with '{replacement}'")),
                            true,
                        ))
                        .with_patch(Patch {
                            patch_id: "p1".to_string(),
                            title: format!("Replace '!' with '{replacement}'"),
                            strategy: "replace_token".to_string(),
                            confidence: 0.99,
                            safe_auto_apply: true,
                            hint: None,
                            edits: vec![self.source.text_edit(span, replacement)],
                        })
                        .build(),
                    );
                    self.push_token(TokenKind::Not, span);
                }
            }

            '=' => {
                if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::EqEq, ByteSpan::new(start, self.pos));
                } else if self.peek() == Some('>') {
                    self.bump();
                    self.push_token(TokenKind::FatArrow, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Eq, ByteSpan::new(start, self.pos));
                }
            }

            '+' => {
                if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::PlusEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Plus, ByteSpan::new(start, self.pos));
                }
            }

            '-' => {
                if self.peek() == Some('>') {
                    self.bump();
                    self.push_token(TokenKind::Arrow, ByteSpan::new(start, self.pos));
                } else if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::MinusEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Minus, ByteSpan::new(start, self.pos));
                }
            }

            '*' => {
                if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::StarEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Star, ByteSpan::new(start, self.pos));
                }
            }

            '/' => {
                if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::SlashEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Slash, ByteSpan::new(start, self.pos));
                }
            }

            '<' => {
                if self.peek() == Some('<') {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        self.push_token(TokenKind::ShlEq, ByteSpan::new(start, self.pos));
                    } else {
                        self.push_token(TokenKind::Shl, ByteSpan::new(start, self.pos));
                    }
                } else if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::LtEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Lt, ByteSpan::new(start, self.pos));
                }
            }

            '>' => {
                if self.peek() == Some('>') {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        self.push_token(TokenKind::ShrEq, ByteSpan::new(start, self.pos));
                    } else {
                        self.push_token(TokenKind::Shr, ByteSpan::new(start, self.pos));
                    }
                } else if self.peek() == Some('=') {
                    self.bump();
                    self.push_token(TokenKind::GtEq, ByteSpan::new(start, self.pos));
                } else {
                    self.push_token(TokenKind::Gt, ByteSpan::new(start, self.pos));
                }
            }

            other => {
                let span = ByteSpan::new(start, self.pos);
                self.diagnostics.push(
                    Diagnostic::builder(
                        ErrorCode::E1001,
                        format!("Unexpected character '{other}'."),
                    )
                    .with_span(self.source.diagnostic_span(
                        span,
                        SpanRole::Primary,
                        Some(format!("unexpected character '{other}'")),
                        true,
                    ))
                    .build(),
                );
            }
        }
    }

    fn lex_ident_or_keyword(&mut self) {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_alphanumeric() || ch == '_' {
                self.bump();
            } else {
                break;
            }
        }
        let lexeme = &self.text[start..self.pos];
        let span = ByteSpan::new(start, self.pos);
        let kind = match lexeme {
            "pub" => TokenKind::Pub,
            "extern" => TokenKind::Extern,
            "async" => TokenKind::Async,
            "fn" => TokenKind::Fn,
            "let" => TokenKind::Let,
            "mut" => TokenKind::Mut,
            "const" => TokenKind::Const,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "trait" => TokenKind::Trait,
            "impl" => TokenKind::Impl,
            "use" => TokenKind::Use,
            "as" => TokenKind::As,
            "return" => TokenKind::Return,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "while" => TokenKind::While,
            "defer" => TokenKind::Defer,
            "requires" => TokenKind::Requires,
            "ensures" => TokenKind::Ensures,
            "invariant" => TokenKind::Invariant,
            "old" => TokenKind::Old,
            "test" => TokenKind::Test,
            "assert" => TokenKind::Assert,
            "and" => TokenKind::And,
            "or" => TokenKind::Or,
            "not" => TokenKind::Not,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "none" => TokenKind::None,
            "ffi" => TokenKind::Ffi,
            "await" => TokenKind::Await,
            _ => TokenKind::Ident(lexeme.to_string()),
        };
        self.push_token(kind, span);
    }

    fn lex_number(&mut self) {
        let start = self.pos;

        // Hex, binary, or octal integer prefixes
        if self.peek() == Some('0') {
            match self.peek_second() {
                Some('x' | 'X') => {
                    self.pos += 2;
                    let digits_start = self.pos;
                    while let Some(c) = self.peek() {
                        if c.is_ascii_hexdigit() || c == '_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let span = ByteSpan::new(start, self.pos);
                    if self.pos == digits_start {
                        self.emit_invalid_number(span, "Expected hexadecimal digits after '0x'.");
                    }
                    self.push_token(
                        TokenKind::IntLit(self.text[start..self.pos].to_string()),
                        span,
                    );
                    return;
                }
                Some('b' | 'B') => {
                    self.pos += 2;
                    let digits_start = self.pos;
                    while let Some(c) = self.peek() {
                        if matches!(c, '0' | '1' | '_') {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let span = ByteSpan::new(start, self.pos);
                    if self.pos == digits_start {
                        self.emit_invalid_number(span, "Expected binary digits after '0b'.");
                    }
                    self.push_token(
                        TokenKind::IntLit(self.text[start..self.pos].to_string()),
                        span,
                    );
                    return;
                }
                Some('o' | 'O') => {
                    self.pos += 2;
                    let digits_start = self.pos;
                    while let Some(c) = self.peek() {
                        if matches!(c, '0'..='7' | '_') {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let span = ByteSpan::new(start, self.pos);
                    if self.pos == digits_start {
                        self.emit_invalid_number(span, "Expected octal digits after '0o'.");
                    }
                    self.push_token(
                        TokenKind::IntLit(self.text[start..self.pos].to_string()),
                        span,
                    );
                    return;
                }
                _ => {}
            }
        }

        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == '_' {
                self.bump();
            } else {
                break;
            }
        }

        let mut is_float = false;

        // Fractional part only if `.` is followed by a digit (avoids eating method calls like `1.abs()`).
        if self.peek() == Some('.') && self.peek_second().is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            self.bump();
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() || c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
        }

        // Optional exponent `e+10` / `E-3`
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            let exp_start = self.pos;
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() || c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
            if self.pos == exp_start {
                self.emit_invalid_number(
                    ByteSpan::new(start, self.pos),
                    "Expected exponent digits in floating-point literal.",
                );
            }
        }

        let span = ByteSpan::new(start, self.pos);
        let raw = self.text[start..self.pos].to_string();
        if is_float {
            self.push_token(TokenKind::FloatLit(raw), span);
        } else {
            self.push_token(TokenKind::IntLit(raw), span);
        }
    }

    fn emit_invalid_number(&mut self, span: ByteSpan, msg: &str) {
        self.diagnostics.push(
            Diagnostic::builder(ErrorCode::E1004, msg)
                .with_span(self.source.diagnostic_span(
                    span,
                    SpanRole::Primary,
                    Some("invalid numeric literal".to_string()),
                    true,
                ))
                .build(),
        );
    }

    fn lex_string(&mut self) {
        let start = self.pos;
        let quote = string_delimiter(&self.text[start..self.end]);
        self.pos += quote.len();
        let multiline = quote.len() == 3;
        let mut value = String::new();
        let mut closed = false;
        let mut scan_interpolations = true;
        // Cache the end of the current line so strings with many escapes or braces do not
        // rescan the rest of the line in O(n^2) time.
        let mut cached_line_end = 0usize;

        while let Some(ch) = self.peek() {
            let rest = &self.text[self.pos..self.end];
            if rest.starts_with(quote) {
                self.pos += quote.len();
                closed = true;
                break;
            }

            match ch {
                '\n' | '\r' if !multiline => break,
                '{' if rest.starts_with("{{") => {
                    self.pos += 2;
                    value.push_str("{{");
                }
                '{' if scan_interpolations => {
                    let remaining = &rest[1..];
                    let end = if multiline {
                        remaining.len()
                    } else {
                        if self.pos + 1 > cached_line_end {
                            cached_line_end = self.text[self.pos + 1..self.end]
                                .find(['\r', '\n'])
                                .map_or(self.end, |i| self.pos + 1 + i);
                        }
                        cached_line_end - (self.pos + 1)
                    };
                    if let Some(close) = interpolation_end(&remaining[..end]) {
                        let len = close + 2;
                        value.push_str(&rest[..len]);
                        self.pos += len;
                    } else {
                        scan_interpolations = false;
                        self.pos += 1;
                        value.push('{');
                    }
                }
                '\\' => {
                    let escape_start = self.pos;
                    self.bump();
                    if self.pos > cached_line_end {
                        cached_line_end = self.text[self.pos..self.end]
                            .find(['\n', '\r'])
                            .map_or(self.end, |i| self.pos + i);
                    }
                    let line_end = cached_line_end;
                    match decode_escape(&self.text[self.pos..line_end]) {
                        Ok((ch, len)) => {
                            value.push(ch);
                            self.pos += len;
                        }
                        Err((_, 0)) if !multiline => break,
                        Err((message, len)) => {
                            self.pos += len;
                            let span = ByteSpan::new(escape_start, self.pos);
                            value.push_str(&self.text[escape_start..self.pos]);
                            self.diagnostics.push(
                                Diagnostic::builder(ErrorCode::E1005, message)
                                    .with_span(self.source.diagnostic_span(
                                        span,
                                        SpanRole::Primary,
                                        Some("invalid escape sequence".to_string()),
                                        true,
                                    ))
                                    .build(),
                            );
                        }
                    }
                }
                other => {
                    self.bump();
                    value.push(other);
                }
            }
        }

        let span = ByteSpan::new(start, self.pos);
        if !closed {
            self.diagnostics.push(
                Diagnostic::builder(
                    ErrorCode::E1002,
                    format!("Unterminated string literal; expected closing '{quote}'."),
                )
                .with_span(self.source.diagnostic_span(
                    span,
                    SpanRole::Primary,
                    Some("string literal is not terminated".to_string()),
                    true,
                ))
                .with_patch(Patch {
                    patch_id: "p1".to_string(),
                    title: format!("Insert missing closing quote '{quote}'"),
                    strategy: "insert_token".to_string(),
                    confidence: 0.90,
                    safe_auto_apply: false,
                    hint: None,
                    edits: vec![self.source.text_edit(ByteSpan::point(self.pos), quote)],
                })
                .build(),
            );
        }

        self.push_token(TokenKind::StringLit(value), span);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_supported_escapes() {
        for (rest, ch, len) in [
            ("n", '\n', 1),
            ("t", '\t', 1),
            ("0", '\0', 1),
            ("'", '\'', 1),
            ("{", '{', 1),
            ("x41rest", 'A', 3),
            ("x00", '\0', 3),
            ("x7F", '\u{7F}', 3),
            ("u{AC00}", '\u{AC00}', 7),
            ("u{1F600}\"", '\u{1F600}', 8),
            ("u{0041}", 'A', 7),
        ] {
            assert_eq!(decode_escape(rest), Ok((ch, len)), "escape {rest}");
        }
    }

    #[test]
    fn rejects_other_escapes_with_their_length() {
        for (rest, len) in [
            ("q", 1),
            ("xFF", 3),
            ("x4\"", 2),
            ("xZZ", 1),
            ("u0041", 1),
            ("u{D800}", 7),
            ("u{110000}", 9),
            ("u{1234567}", 10),
            ("u{}", 3),
            ("u{41\"", 2),
        ] {
            let result = decode_escape(rest);
            assert!(
                matches!(result, Err((_, l)) if l == len),
                "escape {rest}: {result:?}"
            );
        }
        assert!(matches!(decode_escape(""), Err((_, 0))));
    }

    #[test]
    fn string_literals_nest_inside_interpolations() {
        let src = SourceFile::new(
            "nest.avo",
            r#"let s = "l={xs.join(",")} {{x}}" + "unclosed {x" + "b""#.to_string(),
        );
        let lexed = lex(&src);
        let strings: Vec<_> = lexed
            .tokens
            .iter()
            .filter_map(|t| match &t.kind {
                TokenKind::StringLit(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(strings, [r#"l={xs.join(",")} {{x}}"#, "unclosed {x", "b"]);
        assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    }

    #[test]
    fn invalid_escapes_are_e1005_and_keep_the_literal_lexing() {
        let src = SourceFile::new("esc.avo", r#"let s = "a\qb" + "\u{AC00}""#.to_string());
        let lexed = lex(&src);
        let codes: Vec<_> = lexed.diagnostics.iter().map(|d| d.code.clone()).collect();
        assert_eq!(codes, vec!["E1005".to_string()]);
        let strings: Vec<_> = lexed
            .tokens
            .iter()
            .filter_map(|t| match &t.kind {
                TokenKind::StringLit(v) => Some(v.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(strings, vec![r"a\qb".to_string(), "\u{AC00}".to_string()]);
    }

    #[test]
    fn lexes_core_week1_tokens() {
        let src = SourceFile::new(
            "ok.avo",
            "pub fn withdraw(balance: mut i64, amount: i64) -> i64\n  requires amount > 0\n  ensures balance == old(balance) - amount\n{\n  balance -= amount\n  return balance\n}\n",
        );
        let res = lex(&src);
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        assert_eq!(res.tokens[0].kind, TokenKind::Pub);
        assert_eq!(res.tokens[1].kind, TokenKind::Fn);
        assert_eq!(res.tokens[2].kind, TokenKind::Ident("withdraw".to_string()));
        assert_eq!(res.tokens.last().unwrap().kind, TokenKind::Eof);
    }

    #[test]
    fn lexes_range_operator_separately_from_field_access() {
        let src = SourceFile::new("range.avo", "start..end by step\nvalue.field");
        let res = lex(&src);
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let kinds: Vec<_> = res.tokens.iter().map(|token| &token.kind).collect();
        assert_eq!(
            kinds,
            vec![
                &TokenKind::Ident("start".into()),
                &TokenKind::DotDot,
                &TokenKind::Ident("end".into()),
                &TokenKind::Ident("by".into()),
                &TokenKind::Ident("step".into()),
                &TokenKind::Ident("value".into()),
                &TokenKind::Dot,
                &TokenKind::Ident("field".into()),
                &TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn diagnoses_forbidden_patterns_and_recovers() {
        let src = SourceFile::new("bad.avo", "let x = std::fs.read(a && !b);");
        let res = lex(&src);
        let codes: Vec<&str> = res.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, vec!["E1011", "E1012", "E1012", "E1010"]);
        assert!(res.diagnostics.iter().all(|d| d.is_auto_fixable()));
    }

    #[test]
    fn unterminated_string_has_identical_span_across_lf_and_crlf() {
        let lf = SourceFile::new("lf.avo", "fn main() {\n    let s = \"unterminated\n}\n");
        let crlf = SourceFile::new(
            "crlf.avo",
            "fn main() {\r\n    let s = \"unterminated\r\n}\r\n",
        );
        let res_lf = lex(&lf);
        let res_crlf = lex(&crlf);
        assert_eq!(res_lf.diagnostics.len(), 1);
        assert_eq!(res_crlf.diagnostics.len(), 1);
        let s_lf = &res_lf.diagnostics[0].spans[0];
        let s_crlf = &res_crlf.diagnostics[0].spans[0];
        assert_eq!(s_lf.line, s_crlf.line);
        assert_eq!(s_lf.col_start, s_crlf.col_start);
        assert_eq!(s_lf.col_end, s_crlf.col_end);
        assert_eq!(s_lf.snippet, s_crlf.snippet);
    }
}
