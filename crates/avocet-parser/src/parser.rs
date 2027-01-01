use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, Patch, SourceFile, SpanRole};
use avocet_lexer::{Token, TokenKind};

use crate::ast::{
    AssertStmt, AssignOp, AssignStmt, AttrArg, AttrValue, Attribute, BinaryOp, Block, ConstDecl,
    ContractClause, ContractKind, DeferStmt, ElseBranch, EnumDecl, EnumVariant, EnumVariantKind,
    Expr, ExprKind, ExternFnDecl, FieldPattern, FnDecl, FnSignature, ForStmt, ForeignLang,
    ForeignSource, GenericBound, Ident, ImplDecl, InvariantClause, Item, LambdaParam, LetStmt,
    MapEntry, MatchArm, Param, Path, Pattern, PatternKind, Program, ReturnStmt, Stmt, StringPart,
    StructDecl, StructField, StructLitField, TestDecl, TraitDecl, TypeExpr, TypeKind, UnaryOp,
    UseDecl, WhileStmt,
};

/// How many levels a tree may have. A block, an expression, a type or a pattern inside another
/// adds a level, and so does each operator and each call or field of a chain, whose tree grows to
/// the left. The compiler threads have the stack for this depth (`avocet_diag::stack`).
const MAX_NESTING: usize = 8192;

pub(crate) struct Parser<'a> {
    source: &'a SourceFile,
    tokens: Vec<Token>,
    pos: usize,
    /// The span consumed last, which can be a part of a token (see `expect_generic_close`).
    prev_span: ByteSpan,
    allow_struct_lit: bool,
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// The levels around the current position.
    depth: usize,
    /// The levels of the highest tree parsed at the current level.
    height: usize,
    /// The number of diagnostics up to the `E1031` that stopped the parser.
    pub(crate) stopped: Option<usize>,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(
        source: &'a SourceFile,
        tokens: Vec<Token>,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        Self {
            source,
            tokens,
            pos: 0,
            prev_span: ByteSpan::point(0),
            allow_struct_lit: true,
            diagnostics,
            depth: 0,
            height: 0,
            stopped: None,
        }
    }

    /// Parses a tree one level below the current one.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> T) -> T {
        let height = std::mem::take(&mut self.height);
        self.depth += 1;
        self.check_nesting();
        let parsed = parse(self);
        self.depth -= 1;
        self.height = height.max(self.height + 1);
        self.check_nesting();
        parsed
    }

    /// Records that the tree just parsed became the operand of a new one.
    fn wrapped(&mut self) {
        self.height += 1;
        self.check_nesting();
    }

    /// Stops at the end of the file when the tree has too many levels.
    fn check_nesting(&mut self) {
        if self.depth.max(self.height) <= MAX_NESTING || self.stopped.is_some() {
            return;
        }
        self.emit_error(
            ErrorCode::E1031,
            format!("Code is nested more than {MAX_NESTING} levels deep."),
            self.current().span,
            "move the inner code into a function, or split the chain with 'let'",
        );
        self.stopped = Some(self.diagnostics.len());
        self.pos = self.tokens.len() - 1;
    }

    fn current(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or_else(|| {
            self.tokens
                .last()
                .expect("token stream always ends with Eof")
        })
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.current().kind
    }

    fn peek_offset_kind(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos + offset)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    fn is_eof(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::Eof)
    }

    fn bump(&mut self) -> Token {
        let tok = self.current().clone();
        if !matches!(tok.kind, TokenKind::Eof) {
            self.pos += 1;
            self.prev_span = tok.span;
        }
        tok
    }

    fn prev_span(&self) -> ByteSpan {
        self.prev_span
    }

    fn check(&self, kind: &TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> Option<Token> {
        if self.check(kind) {
            Some(self.bump())
        } else {
            None
        }
    }

    fn expect(&mut self, expected: &TokenKind, code: ErrorCode) -> Option<Token> {
        if self.check(expected) {
            Some(self.bump())
        } else {
            let found = self.current().clone();
            self.emit_error(
                code,
                format!("Expected {}, found {}.", expected.describe(), found.kind),
                found.span,
                format!("expected {} here", expected.describe()),
            );
            None
        }
    }

    /// Whether the current token closes a type argument list. The lexer joins the closing `>`
    /// with what follows it (`Gen<Gen<i64>>`, `let x: Gen<i64>= v`).
    fn at_generic_close(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Gt | TokenKind::GtEq | TokenKind::Shr | TokenKind::ShrEq
        )
    }

    /// Consumes the `>` closing a type argument list. Only the first `>` of a joined token is
    /// consumed: the rest of it stays as the current token.
    fn expect_generic_close(&mut self, open_span: ByteSpan) -> ByteSpan {
        let rest = match self.peek_kind() {
            TokenKind::Shr => TokenKind::Gt,
            TokenKind::ShrEq => TokenKind::GtEq,
            TokenKind::GtEq => TokenKind::Eq,
            _ => return self.expect_closing(&TokenKind::Gt, open_span, "'<'"),
        };
        let token = &mut self.tokens[self.pos];
        let close = ByteSpan::new(token.span.start, token.span.start + 1);
        token.kind = rest;
        token.span.start = close.end;
        token.leading_newline = false;
        self.prev_span = close;
        close
    }

    fn expect_closing(
        &mut self,
        closing: &TokenKind,
        open_span: ByteSpan,
        open_desc: &str,
    ) -> ByteSpan {
        if let Some(tok) = self.eat(closing) {
            tok.span
        } else {
            let found = self.current().clone();
            self.diagnostics.push(
                Diagnostic::builder(
                    ErrorCode::E1025,
                    format!(
                        "Unclosed delimiter {open_desc}; expected {}, found {}.",
                        closing.describe(),
                        found.kind
                    ),
                )
                .with_span(self.source.diagnostic_span(
                    found.span,
                    SpanRole::Primary,
                    Some(format!("expected {} here", closing.describe())),
                    true,
                ))
                .with_span(self.source.diagnostic_span(
                    open_span,
                    SpanRole::Secondary,
                    Some(format!("opening {open_desc} is here")),
                    false,
                ))
                .build(),
            );
            found.span
        }
    }

    fn emit_error(
        &mut self,
        code: ErrorCode,
        message: impl Into<String>,
        span: ByteSpan,
        label: impl Into<String>,
    ) {
        self.diagnostics.push(
            Diagnostic::builder(code, message)
                .with_span(self.source.diagnostic_span(
                    span,
                    SpanRole::Primary,
                    Some(label.into()),
                    true,
                ))
                .build(),
        );
    }

    fn is_top_level_sync(kind: &TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::Pub
                | TokenKind::At
                | TokenKind::Async
                | TokenKind::Fn
                | TokenKind::Test
                | TokenKind::Const
                | TokenKind::Use
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Trait
                | TokenKind::Impl
        )
    }

    fn is_stmt_sync(kind: &TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::RBrace
                | TokenKind::Let
                | TokenKind::Const
                | TokenKind::Return
                | TokenKind::Assert
                | TokenKind::If
                | TokenKind::Match
                | TokenKind::While
                | TokenKind::For
                | TokenKind::Defer
        ) || Self::is_top_level_sync(kind)
    }

    fn synchronize_top_level(&mut self) {
        while !self.is_eof() {
            if Self::is_top_level_sync(self.peek_kind()) {
                break;
            }
            self.bump();
        }
    }

    fn synchronize_stmt(&mut self) {
        while !self.is_eof() {
            if self.current().leading_newline || Self::is_stmt_sync(self.peek_kind()) {
                break;
            }
            self.bump();
        }
    }

    pub(crate) fn parse_program(&mut self) -> Program {
        let start = self.current().span;
        let mut items = Vec::new();

        while !self.is_eof() {
            let before = self.pos;
            if let Some(item) = self.parse_item() {
                items.push(item);
            } else {
                // Guarantee progress on malformed top-level tokens.
                if self.pos == before {
                    self.bump();
                }
                self.synchronize_top_level();
            }
        }

        let end = self.prev_span();
        Program {
            items,
            span: start.merge(end),
        }
    }

    fn parse_item(&mut self) -> Option<Item> {
        let attrs = self.parse_attributes();
        let mut item = self.parse_item_without_attributes()?;
        if !attrs.is_empty() {
            match &mut item {
                Item::Use(d) => d.attrs = attrs,
                Item::Const(d) => d.attrs = attrs,
                Item::Struct(d) => d.attrs = attrs,
                Item::Enum(d) => d.attrs = attrs,
                Item::Trait(d) => d.attrs = attrs,
                Item::Impl(d) => d.attrs = attrs,
                Item::Fn(d) => d.attrs = attrs,
                Item::ExternFn(d) => d.signature.attrs = attrs,
                Item::ExternStruct(d) => d.attrs = attrs,
                Item::Test(d) => d.attrs = attrs,
            }
        }
        Some(item)
    }

    /// Parses `{ "@" IDENT [ "(" [ key ":" value { "," key ":" value } [ "," ] ] ")" ] }`
    /// before a declaration (RFC-0020). Names, targets, and argument values are validated in
    /// HIR, so this keeps every attribute it can read.
    fn parse_attributes(&mut self) -> Vec<Attribute> {
        let mut attrs = Vec::new();
        while self.check(&TokenKind::At) {
            let at = self.bump();
            let Some(name) = self.parse_ident("attribute name after '@'") else {
                continue;
            };
            let mut args = Vec::new();
            let mut has_parens = false;
            let mut end = name.span;
            if let Some(open) = self.eat(&TokenKind::LParen) {
                has_parens = true;
                while !self.is_eof() && !self.check(&TokenKind::RParen) {
                    let before = self.pos;
                    if let Some(arg) = self.parse_attribute_arg() {
                        args.push(arg);
                    } else {
                        self.skip_attribute_arg();
                    }
                    if self.eat(&TokenKind::Comma).is_none() {
                        if !self.check(&TokenKind::RParen) && self.pos == before {
                            self.bump();
                        }
                        if !self.check(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                end = self.expect_closing(&TokenKind::RParen, open.span, "'('");
            }
            attrs.push(Attribute {
                name,
                args,
                has_parens,
                span: at.span.merge(end),
            });
        }
        attrs
    }

    fn parse_attribute_arg(&mut self) -> Option<AttrArg> {
        let key = self.parse_ident("attribute argument name")?;
        self.expect(&TokenKind::Colon, ErrorCode::E1021)?;
        let (value, end) = match self.peek_kind().clone() {
            TokenKind::StringLit(text) => {
                let tok = self.bump();
                let value = match self.parse_string_or_interp(text, tok.span).kind {
                    ExprKind::StringLit(decoded) => AttrValue::Str(decoded),
                    _ => AttrValue::Interpolated,
                };
                (value, tok.span)
            }
            TokenKind::Comma | TokenKind::RParen => {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1023,
                    format!("Expected a value for attribute argument '{}'.", key.name),
                    found.span,
                    "expected a string literal",
                );
                return None;
            }
            _ => {
                let expr = self.parse_expr();
                (AttrValue::Invalid, expr.span)
            }
        };
        Some(AttrArg {
            span: key.span.merge(end),
            key,
            value,
            value_span: end,
        })
    }

    /// True at `@ IDENT`, the start of an attribute outside a declaration list. A lone `@` there
    /// is left to the expression parser, which reports it once.
    fn starts_attribute(&self) -> bool {
        self.check(&TokenKind::At) && matches!(self.peek_offset_kind(1), TokenKind::Ident(_))
    }

    /// Skips the rest of a malformed attribute argument up to its `,` or `)`, stopping before a
    /// token that starts a declaration so recovery never swallows the next item.
    fn skip_attribute_arg(&mut self) {
        let mut depth = 0usize;
        while !self.is_eof() {
            match self.peek_kind() {
                TokenKind::Comma | TokenKind::RParen if depth == 0 => break,
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => depth -= 1,
                kind if Self::is_top_level_sync(kind) => break,
                _ => {}
            }
            self.bump();
        }
    }

    /// Reads attributes written where no declaration can take them (parameters, statements,
    /// invariants) and reports them as unsupported targets (`E4022`).
    fn reject_attributes(&mut self, target: &str) {
        let attrs = self.parse_attributes();
        self.report_unsupported_attributes(&attrs, target);
    }

    fn report_unsupported_attributes(&mut self, attrs: &[Attribute], target: &str) {
        for attr in attrs {
            self.emit_error(
                ErrorCode::E4022,
                format!(
                    "Attribute '@{}' cannot be applied to {target}.",
                    attr.name.name
                ),
                attr.span,
                format!("not allowed on {target}"),
            );
        }
    }

    fn parse_item_without_attributes(&mut self) -> Option<Item> {
        let start = self.current().span;
        match self.peek_kind() {
            TokenKind::Use => self.parse_use_decl().map(Item::Use),
            TokenKind::Test => self.parse_test_decl().map(Item::Test),
            TokenKind::Const => self.parse_const_decl(false, start).map(Item::Const),
            TokenKind::Struct => self
                .parse_struct_decl(false, false, start)
                .map(Item::Struct),
            TokenKind::Enum => self.parse_enum_decl(false, start).map(Item::Enum),
            TokenKind::Trait => self.parse_trait_decl(false, start).map(Item::Trait),
            TokenKind::Impl => self.parse_impl_decl(start).map(Item::Impl),
            TokenKind::Extern => self.parse_extern_item(false, start),
            TokenKind::Fn | TokenKind::Async => self.parse_fn_decl(false, start).map(Item::Fn),
            TokenKind::Pub => {
                self.bump();
                match self.peek_kind() {
                    TokenKind::Fn | TokenKind::Async => {
                        self.parse_fn_decl(true, start).map(Item::Fn)
                    }
                    TokenKind::Extern => self.parse_extern_item(true, start),
                    TokenKind::Const => self.parse_const_decl(true, start).map(Item::Const),
                    TokenKind::Struct => {
                        self.parse_struct_decl(true, false, start).map(Item::Struct)
                    }
                    TokenKind::Enum => self.parse_enum_decl(true, start).map(Item::Enum),
                    TokenKind::Trait => self.parse_trait_decl(true, start).map(Item::Trait),
                    _ => {
                        let found = self.current().clone();
                        self.emit_error(
                            ErrorCode::E1020,
                            format!(
                                "Expected 'fn', 'const', 'struct', 'enum', or 'trait' after 'pub', found {}.",
                                found.kind
                            ),
                            found.span,
                            "expected declaration after 'pub'",
                        );
                        None
                    }
                }
            }
            TokenKind::Ident(name) if name == "class" => {
                let tok = self.bump();
                self.diagnostics.push(
                    Diagnostic::builder(
                        ErrorCode::E1015,
                        "Keyword 'class' does not exist in Avocet; use 'struct', 'trait', and 'impl' instead.",
                    )
                    .with_span(self.source.diagnostic_span(
                        tok.span,
                        SpanRole::Primary,
                        Some("replace 'class' with 'struct' + 'impl'".to_string()),
                        true,
                    ))
                    .with_patch(Patch {
                        patch_id: "p1".to_string(),
                        title: "Replace 'class' with 'struct'".to_string(),
                        strategy: "replace_token".to_string(),
                        confidence: 0.85,
                        safe_auto_apply: false,
                        hint: Some(
                            "Avocet favors composition over inheritance using 'struct' + 'trait' + 'impl'."
                                .to_string(),
                        ),
                        edits: vec![self.source.text_edit(tok.span, "struct")],
                    })
                    .build(),
                );
                None
            }
            _ => {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1020,
                    format!(
                        "Unexpected {} at top level; expected 'fn', 'pub', 'const', 'use', or 'test'.",
                        found.kind
                    ),
                    found.span,
                    "unexpected top-level token",
                );
                None
            }
        }
    }

    fn parse_use_decl(&mut self) -> Option<UseDecl> {
        let use_tok = self.expect(&TokenKind::Use, ErrorCode::E1020)?;

        // RFC-0004 foreign import: `use c "sqlite3.h" [as alias]` / `use py "numpy" [as alias]`.
        if let TokenKind::Ident(lang_name) = self.peek_kind().clone()
            && matches!(lang_name.as_str(), "c" | "py")
            && let TokenKind::StringLit(source) = self.peek_offset_kind(1).clone()
        {
            let lang_tok = self.bump();
            let src_tok = self.bump();
            let lang = if lang_name == "c" {
                ForeignLang::C
            } else {
                ForeignLang::Py
            };
            let alias = if self.eat(&TokenKind::As).is_some() {
                Some(self.parse_ident("alias identifier after 'as'")?)
            } else {
                None
            };
            // The path records the language keyword plus the default alias derived from the
            // header stem / module tail, so non-FFI consumers still see a well-formed path.
            let default_alias = foreign_default_alias(lang, &source);
            let path = Path {
                segments: vec![
                    Ident {
                        name: lang_name,
                        span: lang_tok.span,
                    },
                    Ident {
                        name: default_alias,
                        span: src_tok.span,
                    },
                ],
                span: lang_tok.span.merge(src_tok.span),
            };
            let end = alias.as_ref().map_or(src_tok.span, |a| a.span);
            return Some(UseDecl {
                attrs: Vec::new(),
                path,
                alias,
                foreign: Some(ForeignSource {
                    lang,
                    source,
                    source_span: src_tok.span,
                }),
                span: use_tok.span.merge(end),
            });
        }

        let path = self.parse_path()?;
        let alias = if self.eat(&TokenKind::As).is_some() {
            Some(self.parse_ident("alias identifier after 'as'")?)
        } else {
            None
        };
        let end = alias.as_ref().map_or(path.span, |a| a.span);
        Some(UseDecl {
            attrs: Vec::new(),
            path,
            alias,
            foreign: None,
            span: use_tok.span.merge(end),
        })
    }

    fn parse_const_decl(&mut self, is_pub: bool, start: ByteSpan) -> Option<ConstDecl> {
        self.expect(&TokenKind::Const, ErrorCode::E1020)?;
        let name = self.parse_ident("constant name")?;
        self.expect(&TokenKind::Colon, ErrorCode::E1022);
        let ty = self.parse_type();
        self.expect(&TokenKind::Eq, ErrorCode::E1020);
        let value = self.parse_expr();
        let span = start.merge(value.span);
        Some(ConstDecl {
            attrs: Vec::new(),
            is_pub,
            name,
            ty,
            value,
            span,
        })
    }

    /// Parses a struct from its `struct` keyword. An `extern struct` takes no invariants and no
    /// field defaults: the toolchain creates its values.
    fn parse_struct_decl(
        &mut self,
        is_pub: bool,
        is_extern: bool,
        start: ByteSpan,
    ) -> Option<StructDecl> {
        self.expect(&TokenKind::Struct, ErrorCode::E1020)?;
        let name = self.parse_ident("struct name")?;
        let (generic_params, generic_bounds) = if self.check(&TokenKind::Lt) {
            self.parse_generic_params()
        } else {
            (Vec::new(), Vec::new())
        };

        let Some(open) = self.expect(&TokenKind::LBrace, ErrorCode::E1024) else {
            return Some(StructDecl {
                attrs: Vec::new(),
                is_pub,
                span: start.merge(name.span),
                name,
                generic_params,
                generic_bounds,
                fields: Vec::new(),
                invariants: Vec::new(),
            });
        };

        let mut fields = Vec::new();
        let mut invariants = Vec::new();

        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            let before = self.pos;
            let attrs = self.parse_attributes();
            if self.check(&TokenKind::Invariant) {
                self.report_unsupported_attributes(&attrs, "an 'invariant' clause");
                let inv_tok = self.bump();
                if is_extern {
                    self.emit_error(
                        ErrorCode::E1020,
                        format!("'extern struct {}' cannot have an 'invariant'.", name.name),
                        inv_tok.span,
                        "the built-in implementation keeps these values valid",
                    );
                }
                if self.check(&TokenKind::RBrace) || self.is_eof() {
                    let span = self.current().span;
                    self.emit_error(
                        ErrorCode::E1026,
                        "Expected boolean condition expression in 'invariant' clause.",
                        span,
                        "missing invariant condition",
                    );
                } else {
                    let condition = self.parse_expr();
                    let clause_span = inv_tok.span.merge(condition.span);
                    let raw_text = self.source.slice(clause_span).trim().to_string();
                    invariants.push(InvariantClause {
                        condition,
                        raw_text,
                        span: clause_span,
                    });
                }
            } else if let Some(mut field) = self.parse_struct_field() {
                if is_extern && let Some(default) = field.default.take() {
                    self.emit_error(
                        ErrorCode::E1020,
                        format!(
                            "Field '{}' of 'extern struct {}' cannot have a default value.",
                            field.name.name, name.name
                        ),
                        default.span,
                        "only the built-in implementation creates these values",
                    );
                }
                field.attrs = attrs;
                fields.push(field);
                // Allow optional comma between fields
                self.eat(&TokenKind::Comma);
            }

            if self.pos == before {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1020,
                    format!(
                        "Unexpected {} inside struct '{}'; expected field declaration or 'invariant'.",
                        found.kind, name.name
                    ),
                    found.span,
                    "unexpected token in struct body",
                );
                self.bump();
            }
        }

        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        Some(StructDecl {
            attrs: Vec::new(),
            is_pub,
            name,
            generic_params,
            generic_bounds,
            fields,
            invariants,
            span: start.merge(close),
        })
    }

    fn parse_struct_field(&mut self) -> Option<StructField> {
        let field_start = self.current().span;
        let is_pub = self.eat(&TokenKind::Pub).is_some();
        self.parse_field(is_pub, field_start)
    }

    /// A field of an enum variant. It is as visible as the enum, so it takes no `pub` (RFC-0028).
    fn parse_variant_field(&mut self) -> Option<StructField> {
        if let Some(pub_tok) = self.eat(&TokenKind::Pub) {
            // The patch also removes the blanks after `pub`, but no comment or line break.
            let rest = &self.source.content()[pub_tok.span.end..];
            let blanks = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let removed = ByteSpan::new(pub_tok.span.start, pub_tok.span.end + blanks);
            self.diagnostics.push(
                Diagnostic::builder(
                    ErrorCode::E1020,
                    "Unexpected 'pub' on a variant field; variant fields are as visible as their enum.",
                )
                .with_span(self.source.diagnostic_span(
                    pub_tok.span,
                    SpanRole::Primary,
                    Some("remove 'pub'".to_string()),
                    true,
                ))
                .with_patch(Patch {
                    patch_id: "p1".to_string(),
                    title: "Remove 'pub'".to_string(),
                    strategy: "remove_token".to_string(),
                    confidence: 0.99,
                    safe_auto_apply: true,
                    hint: None,
                    edits: vec![self.source.text_edit(removed, "")],
                })
                .build(),
            );
        }
        let field_start = self.current().span;
        self.parse_field(false, field_start)
    }

    fn parse_field(&mut self, is_pub: bool, field_start: ByteSpan) -> Option<StructField> {
        let name = self.parse_ident("struct field name")?;
        if self.eat(&TokenKind::Colon).is_none() {
            let found = self.current().clone();
            self.emit_error(
                ErrorCode::E1022,
                format!(
                    "Struct field '{}' requires an explicit type annotation (': Type').",
                    name.name
                ),
                found.span,
                "expected ':' followed by field type",
            );
            return Some(StructField {
                attrs: Vec::new(),
                is_pub,
                span: field_start.merge(name.span),
                name,
                ty: TypeExpr {
                    kind: TypeKind::Error,
                    span: found.span,
                },
                default: None,
            });
        }
        let ty = self.parse_type();
        let default = if !self.current().leading_newline && self.eat(&TokenKind::Eq).is_some() {
            Some(self.parse_expr())
        } else {
            None
        };
        let end = default.as_ref().map_or(ty.span, |d| d.span);
        Some(StructField {
            attrs: Vec::new(),
            is_pub,
            name,
            ty,
            default,
            span: field_start.merge(end),
        })
    }

    fn parse_enum_decl(&mut self, is_pub: bool, start: ByteSpan) -> Option<EnumDecl> {
        self.expect(&TokenKind::Enum, ErrorCode::E1020)?;
        let name = self.parse_ident("enum name")?;
        let (generic_params, generic_bounds) = if self.check(&TokenKind::Lt) {
            self.parse_generic_params()
        } else {
            (Vec::new(), Vec::new())
        };

        let Some(open) = self.expect(&TokenKind::LBrace, ErrorCode::E1024) else {
            return Some(EnumDecl {
                attrs: Vec::new(),
                is_pub,
                span: start.merge(name.span),
                name,
                generic_params,
                generic_bounds,
                variants: Vec::new(),
            });
        };

        let mut variants = Vec::new();
        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            let before = self.pos;
            let attrs = self.parse_attributes();
            if let Some(mut variant) = self.parse_enum_variant() {
                variant.attrs = attrs;
                variants.push(variant);
                self.eat(&TokenKind::Comma);
            }
            if self.pos == before {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1020,
                    format!(
                        "Unexpected {} inside enum '{}'; expected variant name.",
                        found.kind, name.name
                    ),
                    found.span,
                    "unexpected token in enum body",
                );
                self.bump();
            }
        }

        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        Some(EnumDecl {
            attrs: Vec::new(),
            is_pub,
            name,
            generic_params,
            generic_bounds,
            variants,
            span: start.merge(close),
        })
    }

    fn parse_enum_variant(&mut self) -> Option<EnumVariant> {
        let name = self.parse_ident("enum variant name")?;
        let mut end = name.span;
        let kind = if !self.current().leading_newline && self.check(&TokenKind::LParen) {
            let open = self.bump();
            let mut tys = Vec::new();
            while !self.is_eof() && !self.check(&TokenKind::RParen) {
                tys.push(self.parse_type());
                if self.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            end = self.expect_closing(&TokenKind::RParen, open.span, "'('");
            EnumVariantKind::Tuple(tys)
        } else if !self.current().leading_newline && self.check(&TokenKind::LBrace) {
            let open = self.bump();
            let mut fields = Vec::new();
            while !self.is_eof() && !self.check(&TokenKind::RBrace) {
                let before = self.pos;
                if let Some(f) = self.parse_variant_field() {
                    fields.push(f);
                    self.eat(&TokenKind::Comma);
                }
                if self.pos == before {
                    self.bump();
                }
            }
            end = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
            EnumVariantKind::Struct(fields)
        } else {
            EnumVariantKind::Unit
        };

        Some(EnumVariant {
            attrs: Vec::new(),
            span: name.span.merge(end),
            name,
            kind,
        })
    }

    fn parse_trait_decl(&mut self, is_pub: bool, start: ByteSpan) -> Option<TraitDecl> {
        self.expect(&TokenKind::Trait, ErrorCode::E1020)?;
        let name = self.parse_ident("trait name")?;
        let (generic_params, generic_bounds) = if self.check(&TokenKind::Lt) {
            self.parse_generic_params()
        } else {
            (Vec::new(), Vec::new())
        };

        let Some(open) = self.expect(&TokenKind::LBrace, ErrorCode::E1024) else {
            return Some(TraitDecl {
                attrs: Vec::new(),
                is_pub,
                span: start.merge(name.span),
                name,
                generic_params,
                generic_bounds,
                methods: Vec::new(),
            });
        };

        let mut methods = Vec::new();
        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            let before = self.pos;
            let attrs = self.parse_attributes();
            match self.peek_kind() {
                TokenKind::Fn | TokenKind::Async => {
                    if let Some(mut sig) = self.parse_fn_signature() {
                        sig.attrs = attrs;
                        methods.push(sig);
                    }
                }
                _ => {
                    let found = self.current().clone();
                    self.emit_error(
                        ErrorCode::E1020,
                        format!(
                            "Expected method signature ('fn') inside trait '{}', found {}.",
                            name.name, found.kind
                        ),
                        found.span,
                        "expected 'fn' method signature",
                    );
                    self.bump();
                }
            }
            if self.pos == before {
                self.bump();
            }
        }

        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        Some(TraitDecl {
            attrs: Vec::new(),
            is_pub,
            name,
            generic_params,
            generic_bounds,
            methods,
            span: start.merge(close),
        })
    }

    fn parse_fn_signature(&mut self) -> Option<FnSignature> {
        let start = self.current().span;
        let is_async = self.eat(&TokenKind::Async).is_some();
        self.expect(&TokenKind::Fn, ErrorCode::E1020)?;

        let name = match self.parse_ident("method name") {
            Some(id) => id,
            None => Ident {
                name: "<missing>".to_string(),
                span: self.current().span,
            },
        };

        let (generic_params, generic_bounds) = if self.check(&TokenKind::Lt) {
            self.parse_generic_params()
        } else {
            (Vec::new(), Vec::new())
        };

        let params = self.parse_param_list();

        let return_type = if self.eat(&TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };

        let contracts = self.parse_contract_clauses();
        let end = self.prev_span();

        Some(FnSignature {
            attrs: Vec::new(),
            is_async,
            name,
            generic_params,
            generic_bounds,
            params,
            return_type,
            contracts,
            span: start.merge(end),
        })
    }

    fn parse_impl_decl(&mut self, start: ByteSpan) -> Option<ImplDecl> {
        self.expect(&TokenKind::Impl, ErrorCode::E1020)?;
        let (generic_params, generic_bounds) = if self.check(&TokenKind::Lt) {
            self.parse_generic_params()
        } else {
            (Vec::new(), Vec::new())
        };

        let first_ty = self.parse_type();
        let (trait_path, trait_generic_args, target_type) = if self.eat(&TokenKind::For).is_some() {
            let (trait_path, trait_generic_args) = match first_ty.kind {
                TypeKind::Named { path, generic_args } => (Some(path), generic_args),
                _ => {
                    self.emit_error(
                        ErrorCode::E1022,
                        "Expected a trait path before 'for' in 'impl' declaration.",
                        first_ty.span,
                        "expected trait path here",
                    );
                    (None, Vec::new())
                }
            };
            let target = self.parse_type();
            (trait_path, trait_generic_args, target)
        } else {
            (None, Vec::new(), first_ty)
        };

        let Some(open) = self.expect(&TokenKind::LBrace, ErrorCode::E1024) else {
            return Some(ImplDecl {
                attrs: Vec::new(),
                span: start.merge(target_type.span),
                generic_params,
                generic_bounds,
                trait_path,
                trait_generic_args,
                target_type,
                methods: Vec::new(),
            });
        };

        let mut methods = Vec::new();
        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            let before = self.pos;
            let attrs = self.parse_attributes();
            let method_start = self.current().span;
            match self.peek_kind() {
                TokenKind::Pub => {
                    self.bump();
                    if matches!(self.peek_kind(), TokenKind::Fn | TokenKind::Async) {
                        if let Some(mut m) = self.parse_fn_decl(true, method_start) {
                            m.attrs = attrs;
                            methods.push(m);
                        }
                    } else {
                        let found = self.current().clone();
                        self.emit_error(
                            ErrorCode::E1020,
                            format!(
                                "Expected 'fn' after 'pub' inside 'impl', found {}.",
                                found.kind
                            ),
                            found.span,
                            "expected 'fn' method declaration",
                        );
                        self.bump();
                    }
                }
                TokenKind::Fn | TokenKind::Async => {
                    if let Some(mut m) = self.parse_fn_decl(false, method_start) {
                        m.attrs = attrs;
                        methods.push(m);
                    }
                }
                _ => {
                    let found = self.current().clone();
                    self.emit_error(
                        ErrorCode::E1020,
                        format!(
                            "Expected method declaration ('fn') inside 'impl', found {}.",
                            found.kind
                        ),
                        found.span,
                        "expected 'fn' method declaration",
                    );
                    self.bump();
                }
            }
            if self.pos == before {
                self.bump();
            }
        }

        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        Some(ImplDecl {
            attrs: Vec::new(),
            generic_params,
            generic_bounds,
            trait_path,
            trait_generic_args,
            target_type,
            methods,
            span: start.merge(close),
        })
    }

    fn parse_param_list(&mut self) -> Vec<Param> {
        let mut params = Vec::new();
        if let Some(lparen) = self.expect(&TokenKind::LParen, ErrorCode::E1020) {
            while !self.is_eof() && !self.check(&TokenKind::RParen) {
                let before = self.pos;
                if let Some(param) = self.parse_param() {
                    params.push(param);
                } else if self.pos == before {
                    self.bump();
                }

                if self.eat(&TokenKind::Comma).is_none() {
                    if !self.check(&TokenKind::RParen)
                        && !self.check(&TokenKind::LBrace)
                        && !self.check(&TokenKind::Arrow)
                    {
                        let found = self.current().clone();
                        self.emit_error(
                            ErrorCode::E1020,
                            format!(
                                "Expected ',' or ')' in parameter list, found {}.",
                                found.kind
                            ),
                            found.span,
                            "expected ',' or ')'",
                        );
                        // Recover up to `,`, `)`, `{`, or `->`
                        while !self.is_eof()
                            && !matches!(
                                self.peek_kind(),
                                TokenKind::Comma
                                    | TokenKind::RParen
                                    | TokenKind::LBrace
                                    | TokenKind::Arrow
                            )
                        {
                            self.bump();
                        }
                        self.eat(&TokenKind::Comma);
                    } else {
                        break;
                    }
                }
            }
            self.expect_closing(&TokenKind::RParen, lparen.span, "'('");
        }
        params
    }

    fn parse_contract_clauses(&mut self) -> Vec<ContractClause> {
        let mut contracts = Vec::new();
        while matches!(self.peek_kind(), TokenKind::Requires | TokenKind::Ensures) {
            let clause_start = self.current().span;
            let kind = match self.bump().kind {
                TokenKind::Requires => ContractKind::Requires,
                TokenKind::Ensures => ContractKind::Ensures,
                _ => unreachable!(),
            };
            if self.check(&TokenKind::LBrace)
                || self.check(&TokenKind::Requires)
                || self.check(&TokenKind::Ensures)
                || self.is_eof()
            {
                let span = self.current().span;
                self.emit_error(
                    ErrorCode::E1026,
                    "Expected boolean condition expression in contract clause.",
                    span,
                    "missing contract condition",
                );
                contracts.push(ContractClause {
                    kind,
                    condition: Expr {
                        kind: ExprKind::Error,
                        span,
                    },
                    raw_text: self.source.slice(clause_start).trim().to_string(),
                    span: clause_start,
                });
                continue;
            }
            let condition = self.parse_expr_no_struct_lit();
            let clause_span = clause_start.merge(condition.span);
            let raw_text = self.source.slice(clause_span).trim().to_string();
            contracts.push(ContractClause {
                kind,
                condition,
                raw_text,
                span: clause_span,
            });
        }
        contracts
    }

    fn parse_fn_decl(&mut self, is_pub: bool, start: ByteSpan) -> Option<FnDecl> {
        let is_async = self.eat(&TokenKind::Async).is_some();
        self.expect(&TokenKind::Fn, ErrorCode::E1020)?;

        let name = match self.parse_ident("function name") {
            Some(id) => id,
            None => Ident {
                name: "<missing>".to_string(),
                span: self.current().span,
            },
        };

        let (generic_params, generic_bounds) = if self.check(&TokenKind::Lt) {
            self.parse_generic_params()
        } else {
            (Vec::new(), Vec::new())
        };

        let params = self.parse_param_list();

        let return_type = if self.eat(&TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };

        let contracts = self.parse_contract_clauses();

        let body = if self.check(&TokenKind::LBrace) {
            self.parse_block()
        } else {
            let found = self.current().clone();
            self.emit_error(
                ErrorCode::E1024,
                format!(
                    "Expected function body block '{{ ... }}', found {}.",
                    found.kind
                ),
                found.span,
                "expected '{' to start function body",
            );
            Block {
                stmts: Vec::new(),
                tail_expr: None,
                span: found.span,
            }
        };

        let span = start.merge(body.span);
        Some(FnDecl {
            attrs: Vec::new(),
            is_pub,
            is_async,
            name,
            generic_params,
            generic_bounds,
            params,
            return_type,
            contracts,
            body,
            span,
        })
    }

    fn parse_extern_item(&mut self, is_pub: bool, start: ByteSpan) -> Option<Item> {
        if self.peek_offset_kind(1) == &TokenKind::Struct {
            self.bump();
            self.parse_struct_decl(is_pub, true, start)
                .map(Item::ExternStruct)
        } else {
            self.parse_extern_fn_decl(is_pub, start).map(Item::ExternFn)
        }
    }

    fn parse_extern_fn_decl(&mut self, is_pub: bool, start: ByteSpan) -> Option<ExternFnDecl> {
        self.expect(&TokenKind::Extern, ErrorCode::E1020)?;
        let is_async = self.eat(&TokenKind::Async).is_some();
        self.expect(&TokenKind::Fn, ErrorCode::E1020)?;
        let name = self.parse_ident("external function name")?;
        let (generic_params, generic_bounds) = if self.check(&TokenKind::Lt) {
            self.parse_generic_params()
        } else {
            (Vec::new(), Vec::new())
        };
        let params = self.parse_param_list();
        let return_type = if self.eat(&TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let contracts = self.parse_contract_clauses();
        let end = self.prev_span();
        let signature = FnSignature {
            attrs: Vec::new(),
            is_async,
            name,
            generic_params,
            generic_bounds,
            params,
            return_type,
            contracts,
            span: start.merge(end),
        };
        Some(ExternFnDecl {
            is_pub,
            signature,
            span: start.merge(end),
        })
    }

    fn parse_generic_params(&mut self) -> (Vec<Ident>, Vec<GenericBound>) {
        let mut params = Vec::new();
        let mut bounds = Vec::new();
        let Some(open) = self.eat(&TokenKind::Lt) else {
            return (params, bounds);
        };
        while !self.is_eof() && !self.check(&TokenKind::Gt) {
            let before = self.pos;
            if let Some(id) = self.parse_ident("generic type parameter") {
                if self.eat(&TokenKind::Colon).is_some() {
                    let mut traits = Vec::new();
                    let mut bound_end = id.span;
                    if let Some(first_trait) = self.parse_path() {
                        bound_end = first_trait.span;
                        traits.push(first_trait);
                        while self.eat(&TokenKind::Plus).is_some() {
                            if let Some(next_trait) = self.parse_path() {
                                bound_end = next_trait.span;
                                traits.push(next_trait);
                            } else {
                                break;
                            }
                        }
                    }
                    if !traits.is_empty() {
                        bounds.push(GenericBound {
                            span: id.span.merge(bound_end),
                            param: id.clone(),
                            traits,
                        });
                    }
                }
                params.push(id);
            } else if self.pos == before {
                self.bump();
            }
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect_closing(&TokenKind::Gt, open.span, "'<'");
        (params, bounds)
    }

    fn parse_param(&mut self) -> Option<Param> {
        if self.starts_attribute() {
            self.reject_attributes("a parameter");
        }
        // Method receiver shorthand: `mut self` or `self`
        if self.check(&TokenKind::Mut)
            && matches!(self.peek_offset_kind(1), TokenKind::Ident(s) if s == "self")
        {
            let mut_tok = self.bump();
            let self_tok = self.bump();
            let span = mut_tok.span.merge(self_tok.span);
            return Some(Param {
                name: Ident {
                    name: "self".to_string(),
                    span: self_tok.span,
                },
                is_mut: true,
                is_self: true,
                ty: TypeExpr {
                    kind: TypeKind::SelfType,
                    span: self_tok.span,
                },
                default: None,
                span,
            });
        }
        if matches!(self.peek_kind(), TokenKind::Ident(s) if s == "self")
            && !matches!(self.peek_offset_kind(1), TokenKind::Colon)
        {
            let self_tok = self.bump();
            return Some(Param {
                name: Ident {
                    name: "self".to_string(),
                    span: self_tok.span,
                },
                is_mut: false,
                is_self: true,
                ty: TypeExpr {
                    kind: TypeKind::SelfType,
                    span: self_tok.span,
                },
                default: None,
                span: self_tok.span,
            });
        }

        let name = self.parse_ident("parameter name")?;
        let is_self = name.name == "self";
        if self.eat(&TokenKind::Colon).is_none() {
            let found = self.current().clone();
            self.emit_error(
                ErrorCode::E1022,
                format!(
                    "Function parameter '{}' requires an explicit type annotation (': Type').",
                    name.name
                ),
                found.span,
                "expected ':' followed by parameter type",
            );
            return Some(Param {
                span: name.span,
                name,
                is_mut: false,
                is_self,
                ty: TypeExpr {
                    kind: TypeKind::Error,
                    span: found.span,
                },
                default: None,
            });
        }
        let is_mut = self.eat(&TokenKind::Mut).is_some();
        let ty = self.parse_type();
        let default = if self.eat(&TokenKind::Eq).is_some() {
            Some(self.parse_expr())
        } else {
            None
        };
        let end = default.as_ref().map_or(ty.span, |d| d.span);
        Some(Param {
            span: name.span.merge(end),
            name,
            is_mut,
            is_self,
            ty,
            default,
        })
    }

    fn parse_test_decl(&mut self) -> Option<TestDecl> {
        let test_tok = self.expect(&TokenKind::Test, ErrorCode::E1028)?;
        let (name, name_span) = match self.peek_kind().clone() {
            TokenKind::StringLit(s) => {
                let tok = self.bump();
                (s, tok.span)
            }
            other => {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1028,
                    format!("Expected string literal test name after 'test', found {other}."),
                    found.span,
                    "expected test name string literal, e.g. test \"my test\" { ... }",
                );
                if !matches!(found.kind, TokenKind::LBrace | TokenKind::Eof) {
                    self.bump();
                }
                ("<unnamed>".to_string(), found.span)
            }
        };

        let body = if self.check(&TokenKind::LBrace) {
            self.parse_block()
        } else {
            let found = self.current().clone();
            self.emit_error(
                ErrorCode::E1024,
                format!("Expected test block '{{ ... }}', found {}.", found.kind),
                found.span,
                "expected '{' to start test body",
            );
            Block {
                stmts: Vec::new(),
                tail_expr: None,
                span: found.span,
            }
        };

        let span = test_tok.span.merge(body.span);
        Some(TestDecl {
            attrs: Vec::new(),
            name,
            name_span,
            body,
            span,
        })
    }

    fn parse_ident(&mut self, expected_desc: &str) -> Option<Ident> {
        match self.peek_kind().clone() {
            TokenKind::Ident(name) => {
                let tok = self.bump();
                Some(Ident {
                    name,
                    span: tok.span,
                })
            }
            // RFC-0004: the `ffi` keyword doubles as the built-in namespace head in paths
            // (`ffi.Ptr<T>`, `ffi.View<str>`, `ffi.PinGuard<T>`).
            TokenKind::Ffi if matches!(self.peek_offset_kind(1), TokenKind::Dot) => {
                let tok = self.bump();
                Some(Ident {
                    name: "ffi".to_string(),
                    span: tok.span,
                })
            }
            _ => {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1021,
                    format!("Expected {expected_desc}, found {}.", found.kind),
                    found.span,
                    format!("expected {expected_desc}"),
                );
                None
            }
        }
    }

    fn parse_path(&mut self) -> Option<Path> {
        let first = self.parse_ident("path identifier")?;
        let mut segments = vec![first];
        while self.eat(&TokenKind::Dot).is_some() {
            if let Some(seg) = self.parse_ident("path segment after '.'") {
                segments.push(seg);
            } else {
                break;
            }
        }
        let span = segments
            .first()
            .unwrap()
            .span
            .merge(segments.last().unwrap().span);
        Some(Path { segments, span })
    }

    fn parse_type(&mut self) -> TypeExpr {
        self.nested(Self::parse_type_level)
    }

    fn parse_type_level(&mut self) -> TypeExpr {
        let start = self.current().span;
        let mut ty = match self.peek_kind() {
            TokenKind::LBracket => {
                let open = self.bump();
                let elem = self.parse_type();
                let close = self.expect_closing(&TokenKind::RBracket, open.span, "'['");
                TypeExpr {
                    kind: TypeKind::List(Box::new(elem)),
                    span: start.merge(close),
                }
            }
            TokenKind::LBrace => {
                let open = self.bump();
                let key = self.parse_type();
                self.expect(&TokenKind::Colon, ErrorCode::E1022);
                let value = self.parse_type();
                let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
                TypeExpr {
                    kind: TypeKind::Map {
                        key: Box::new(key),
                        value: Box::new(value),
                    },
                    span: start.merge(close),
                }
            }
            TokenKind::LParen => {
                let open = self.bump();
                let mut elems = Vec::new();
                let mut trailing_comma = false;
                while !self.is_eof() && !self.check(&TokenKind::RParen) {
                    elems.push(self.parse_type());
                    trailing_comma = self.eat(&TokenKind::Comma).is_some();
                    if !trailing_comma {
                        break;
                    }
                }
                let close = self.expect_closing(&TokenKind::RParen, open.span, "'('");
                // `(T)` groups a type, as `(x)` groups an expression; `(T,)` is a one-element
                // tuple. Grouping writes `(fn(i64) -> i64)?`, an optional function value.
                if elems.len() == 1 && !trailing_comma {
                    let mut inner = elems.pop().expect("one element");
                    inner.span = start.merge(close);
                    inner
                } else {
                    TypeExpr {
                        kind: TypeKind::Tuple(elems),
                        span: start.merge(close),
                    }
                }
            }
            TokenKind::Fn => {
                self.bump();
                let mut params = Vec::new();
                if let Some(open) = self.expect(&TokenKind::LParen, ErrorCode::E1022) {
                    while !self.is_eof() && !self.check(&TokenKind::RParen) {
                        let start = self.current().span;
                        let is_mut = self.eat(&TokenKind::Mut).is_some();
                        let mut param = self.parse_type();
                        if is_mut {
                            param = TypeExpr {
                                span: start.merge(param.span),
                                kind: TypeKind::Mut(Box::new(param)),
                            };
                        }
                        params.push(param);
                        if self.eat(&TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                    self.expect_closing(&TokenKind::RParen, open.span, "'('");
                }
                let return_type = if self.eat(&TokenKind::Arrow).is_some() {
                    Some(Box::new(self.parse_type()))
                } else {
                    None
                };
                let end = return_type.as_ref().map_or(self.prev_span(), |rt| rt.span);
                TypeExpr {
                    kind: TypeKind::Fn {
                        params,
                        return_type,
                    },
                    span: start.merge(end),
                }
            }
            // `ffi.Ptr<T>` / `ffi.View<T>`: `parse_path` accepts the `ffi` keyword as path head.
            TokenKind::Ident(_) | TokenKind::Ffi
                if !matches!(self.peek_kind(), TokenKind::Ffi)
                    || matches!(self.peek_offset_kind(1), TokenKind::Dot) =>
            {
                let path = self.parse_path().expect("peeked Ident");
                let mut generic_args = Vec::new();
                let mut end = path.span;
                if let Some(open) = self.eat(&TokenKind::Lt) {
                    while !self.is_eof() && !self.at_generic_close() {
                        generic_args.push(self.parse_type());
                        if self.eat(&TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                    end = self.expect_generic_close(open.span);
                }
                if path.segments.len() == 1
                    && path.segments[0].name == "Self"
                    && generic_args.is_empty()
                {
                    TypeExpr {
                        kind: TypeKind::SelfType,
                        span: start.merge(end),
                    }
                } else {
                    TypeExpr {
                        kind: TypeKind::Named { path, generic_args },
                        span: start.merge(end),
                    }
                }
            }
            _ => {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1022,
                    format!("Expected type annotation, found {}.", found.kind),
                    found.span,
                    "expected a type here",
                );
                TypeExpr {
                    kind: TypeKind::Error,
                    span: found.span,
                }
            }
        };

        // Optional type suffix `T?`. The lexer joins the `??` of `T??`, which wraps twice.
        while matches!(
            self.peek_kind(),
            TokenKind::Question | TokenKind::QuestionQuestion
        ) {
            let suffix = self.bump();
            for end in suffix.span.start + 1..=suffix.span.end {
                let span = ByteSpan::new(ty.span.start, end);
                ty = TypeExpr {
                    kind: TypeKind::Optional(Box::new(ty)),
                    span,
                };
                self.wrapped();
            }
        }

        ty
    }

    fn parse_block(&mut self) -> Block {
        self.nested(Self::parse_block_level)
    }

    fn parse_block_level(&mut self) -> Block {
        let Some(open) = self.expect(&TokenKind::LBrace, ErrorCode::E1024) else {
            return Block {
                stmts: Vec::new(),
                tail_expr: None,
                span: self.current().span,
            };
        };

        let mut stmts = Vec::new();
        let mut tail_expr = None;

        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            if self.starts_attribute() {
                self.reject_attributes("a statement or local declaration");
                continue;
            }
            let before = self.pos;
            match self.peek_kind() {
                TokenKind::Let => {
                    if let Some(stmt) = self.parse_let_stmt() {
                        stmts.push(Stmt::Let(stmt));
                    } else {
                        self.synchronize_stmt();
                    }
                }
                TokenKind::Const => {
                    let start = self.current().span;
                    if let Some(decl) = self.parse_const_decl(false, start) {
                        stmts.push(Stmt::Const(decl));
                    } else {
                        self.synchronize_stmt();
                    }
                }
                TokenKind::Return => {
                    let stmt = self.parse_return_stmt();
                    stmts.push(Stmt::Return(stmt));
                }
                TokenKind::Assert => {
                    let stmt = self.parse_assert_stmt();
                    stmts.push(Stmt::Assert(stmt));
                }
                TokenKind::While => {
                    let stmt = self.parse_while_stmt();
                    stmts.push(Stmt::While(stmt));
                }
                TokenKind::For => {
                    let stmt = self.parse_for_stmt();
                    stmts.push(Stmt::For(stmt));
                }
                TokenKind::Defer => {
                    let stmt = self.parse_defer_stmt();
                    stmts.push(Stmt::Defer(stmt));
                }
                _ => {
                    let expr = self.parse_expr();
                    if let Some(op) = self.try_eat_assign_op() {
                        let valid_target = matches!(
                            expr.kind,
                            ExprKind::Ident(_)
                                | ExprKind::Field { .. }
                                | ExprKind::Index { .. }
                                | ExprKind::Error
                        );
                        if !valid_target {
                            self.emit_error(
                                ErrorCode::E1029,
                                "Invalid assignment target; expected variable, field, or index expression.",
                                expr.span,
                                "cannot assign to this expression",
                            );
                        }
                        let value = self.parse_expr();
                        let span = expr.span.merge(value.span);
                        stmts.push(Stmt::Assign(AssignStmt {
                            target: expr,
                            op,
                            value,
                            span,
                        }));
                    } else if self.check(&TokenKind::RBrace) {
                        tail_expr = Some(Box::new(expr));
                        break;
                    } else {
                        stmts.push(Stmt::Expr(expr));
                    }
                }
            }

            // Guarantee forward progress on any parse failure.
            if self.pos == before {
                self.bump();
                self.synchronize_stmt();
            }
        }

        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        Block {
            stmts,
            tail_expr,
            span: open.span.merge(close),
        }
    }

    fn try_eat_assign_op(&mut self) -> Option<AssignOp> {
        if self.current().leading_newline {
            return None;
        }
        let op = match self.peek_kind() {
            TokenKind::Eq => AssignOp::Assign,
            TokenKind::PlusEq => AssignOp::AddAssign,
            TokenKind::MinusEq => AssignOp::SubAssign,
            TokenKind::StarEq => AssignOp::MulAssign,
            TokenKind::SlashEq => AssignOp::DivAssign,
            TokenKind::PercentEq => AssignOp::ModAssign,
            TokenKind::AmpEq => AssignOp::BitAndAssign,
            TokenKind::CaretEq => AssignOp::BitXorAssign,
            TokenKind::PipeEq => AssignOp::BitOrAssign,
            TokenKind::ShlEq => AssignOp::ShlAssign,
            TokenKind::ShrEq => AssignOp::ShrAssign,
            _ => return None,
        };
        self.bump();
        Some(op)
    }

    fn parse_let_stmt(&mut self) -> Option<LetStmt> {
        let let_tok = self.expect(&TokenKind::Let, ErrorCode::E1020)?;
        let is_mut = self.eat(&TokenKind::Mut).is_some();
        // `let (a, b) = …` / `let Some(x) = …`: a pattern in place of a single name. HIR
        // accepts the irrefutable ones (tuples, bindings, `_`).
        let destructures = matches!(self.peek_kind(), TokenKind::LParen)
            || matches!(self.peek_kind(), TokenKind::Ident(_))
                && matches!(
                    self.peek_offset_kind(1),
                    TokenKind::LParen | TokenKind::Dot | TokenKind::LBrace
                );
        let (name, pattern) = if destructures {
            let pattern = self.parse_pattern();
            let name = Ident {
                name: String::new(),
                span: pattern.span,
            };
            (name, Some(pattern))
        } else {
            (self.parse_ident("variable name after 'let'")?, None)
        };
        let ty = if self.eat(&TokenKind::Colon).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        if self.eat(&TokenKind::Eq).is_none() {
            let found = self.current().clone();
            self.emit_error(
                ErrorCode::E1020,
                format!(
                    "Expected '=' to initialize variable '{}', found {}.",
                    name.name, found.kind
                ),
                found.span,
                "expected '=' and initializer expression",
            );
            return Some(LetStmt {
                span: let_tok.span.merge(name.span),
                is_mut,
                name,
                pattern,
                ty,
                value: Expr {
                    kind: ExprKind::Error,
                    span: found.span,
                },
            });
        }
        let value = self.parse_expr();
        let span = let_tok.span.merge(value.span);
        Some(LetStmt {
            is_mut,
            name,
            pattern,
            ty,
            value,
            span,
        })
    }

    fn parse_return_stmt(&mut self) -> ReturnStmt {
        let ret_tok = self.bump();
        let has_value = !self.is_eof()
            && !self.check(&TokenKind::RBrace)
            && !self.check(&TokenKind::RParen)
            && !self.check(&TokenKind::RBracket)
            && !self.check(&TokenKind::Comma)
            && !self.current().leading_newline;

        let value = if has_value {
            Some(self.parse_expr())
        } else {
            None
        };
        let end = value.as_ref().map_or(ret_tok.span, |v| v.span);
        ReturnStmt {
            value,
            span: ret_tok.span.merge(end),
        }
    }

    fn parse_assert_stmt(&mut self) -> AssertStmt {
        let assert_tok = self.bump();
        let condition = self.parse_expr();
        let message = if !self.current().leading_newline && self.eat(&TokenKind::Comma).is_some() {
            Some(self.parse_expr())
        } else {
            None
        };
        let end = message.as_ref().map_or(condition.span, |m| m.span);
        AssertStmt {
            condition,
            message,
            span: assert_tok.span.merge(end),
        }
    }

    fn parse_while_stmt(&mut self) -> WhileStmt {
        let while_tok = self.bump();
        let condition = if self.check(&TokenKind::LBrace) || self.is_eof() {
            let span = self.current().span;
            self.emit_error(
                ErrorCode::E1023,
                "Expected loop condition expression after 'while'.",
                span,
                "missing 'while' condition",
            );
            Expr {
                kind: ExprKind::Error,
                span,
            }
        } else {
            self.parse_expr_no_struct_lit()
        };
        let body = self.parse_block();
        let span = while_tok.span.merge(body.span);
        WhileStmt {
            condition,
            body,
            span,
        }
    }

    fn parse_for_stmt(&mut self) -> ForStmt {
        let for_tok = self.bump();
        let pattern =
            if self.check(&TokenKind::In) || self.check(&TokenKind::LBrace) || self.is_eof() {
                let span = self.current().span;
                self.emit_error(
                    ErrorCode::E1023,
                    "Expected loop variable pattern after 'for'.",
                    span,
                    "missing pattern after 'for'",
                );
                Pattern {
                    kind: PatternKind::Error,
                    span,
                }
            } else {
                self.parse_pattern()
            };

        self.expect(&TokenKind::In, ErrorCode::E1020);

        let iterable = if self.check(&TokenKind::LBrace) || self.is_eof() {
            let span = self.current().span;
            self.emit_error(
                ErrorCode::E1023,
                "Expected iterable expression after 'in' in 'for' loop.",
                span,
                "missing iterable expression",
            );
            Expr {
                kind: ExprKind::Error,
                span,
            }
        } else {
            self.parse_expr_no_struct_lit()
        };

        let body = self.parse_block();
        let span = for_tok.span.merge(body.span);
        ForStmt {
            pattern,
            iterable,
            body,
            span,
        }
    }

    fn parse_defer_stmt(&mut self) -> DeferStmt {
        let defer_tok = self.bump();
        let body = if self.is_eof()
            || self.check(&TokenKind::RBrace)
            || (self.current().leading_newline && !self.check(&TokenKind::LBrace))
        {
            let span = self.current().span;
            self.emit_error(
                ErrorCode::E1023,
                "Expected block or cleanup expression after 'defer'.",
                span,
                "missing 'defer' body",
            );
            Expr {
                kind: ExprKind::Error,
                span,
            }
        } else {
            self.parse_expr()
        };
        let span = defer_tok.span.merge(body.span);
        DeferStmt { body, span }
    }

    fn parse_expr_no_struct_lit(&mut self) -> Expr {
        let prev = self.allow_struct_lit;
        self.allow_struct_lit = false;
        let expr = self.parse_expr();
        self.allow_struct_lit = prev;
        expr
    }

    fn parse_expr(&mut self) -> Expr {
        self.parse_expr_bp(0)
    }

    fn parse_expr_bp(&mut self, min_bp: u8) -> Expr {
        self.nested(|p| p.parse_expr_level(min_bp))
    }

    fn parse_expr_level(&mut self, min_bp: u8) -> Expr {
        let mut lhs = self.parse_prefix_expr();

        loop {
            // Postfix operators
            lhs = match self.try_parse_postfix(lhs) {
                Ok(updated) => {
                    self.wrapped();
                    lhs = updated;
                    continue;
                }
                Err(lhs) => lhs,
            };

            if self.check(&TokenKind::DotDot) {
                const RANGE_BP: u8 = 56;
                if RANGE_BP < min_bp {
                    break;
                }
                self.bump();
                let end = self.parse_expr_bp(RANGE_BP + 1);
                let step = if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "by") {
                    self.bump();
                    Some(Box::new(self.parse_expr_bp(RANGE_BP + 1)))
                } else {
                    None
                };
                let span = lhs.span.merge(step.as_deref().map_or(end.span, |s| s.span));
                lhs = Expr {
                    kind: ExprKind::Range {
                        start: Box::new(lhs),
                        end: Box::new(end),
                        step,
                    },
                    span,
                };
                self.wrapped();
                continue;
            }

            // Infix binary operators
            let Some((op, l_bp, r_bp, forbidden_pipe_pipe_span)) = self.peek_infix_op() else {
                break;
            };
            if l_bp < min_bp {
                break;
            }

            self.bump();
            if let Some(bad_span) = forbidden_pipe_pipe_span {
                self.diagnostics.push(
                    Diagnostic::builder(
                        ErrorCode::E1012,
                        "Logical operator '||' is forbidden in Avocet; use 'or' instead.",
                    )
                    .with_span(self.source.diagnostic_span(
                        bad_span,
                        SpanRole::Primary,
                        Some("replace '||' with 'or'".to_string()),
                        true,
                    ))
                    .with_patch(Patch {
                        patch_id: "p1".to_string(),
                        title: "Replace '||' with 'or'".to_string(),
                        strategy: "replace_token".to_string(),
                        confidence: 0.99,
                        safe_auto_apply: true,
                        hint: None,
                        edits: vec![self.source.text_edit(bad_span, "or")],
                    })
                    .build(),
                );
            }

            let rhs = self.parse_expr_bp(r_bp);
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(lhs),
                    right: Box::new(rhs),
                },
                span,
            };
            self.wrapped();
        }

        lhs
    }

    fn peek_infix_op(&self) -> Option<(BinaryOp, u8, u8, Option<ByteSpan>)> {
        let tok = self.current();
        let entry = match tok.kind {
            TokenKind::QuestionQuestion => (BinaryOp::Coalesce, 10, 11, None),
            TokenKind::Or => (BinaryOp::Or, 20, 21, None),
            TokenKind::PipePipe => (BinaryOp::Or, 20, 21, Some(tok.span)),
            TokenKind::And => (BinaryOp::And, 30, 31, None),
            TokenKind::EqEq => (BinaryOp::Eq, 40, 41, None),
            TokenKind::BangEq => (BinaryOp::Ne, 40, 41, None),
            TokenKind::Lt => (BinaryOp::Lt, 50, 51, None),
            TokenKind::LtEq => (BinaryOp::Le, 50, 51, None),
            TokenKind::Gt => (BinaryOp::Gt, 50, 51, None),
            TokenKind::GtEq => (BinaryOp::Ge, 50, 51, None),
            TokenKind::Pipe => (BinaryOp::BitOr, 52, 53, None),
            TokenKind::Caret => (BinaryOp::BitXor, 53, 54, None),
            TokenKind::Amp => (BinaryOp::BitAnd, 54, 55, None),
            TokenKind::Shl => (BinaryOp::Shl, 55, 56, None),
            TokenKind::Shr => (BinaryOp::Shr, 55, 56, None),
            TokenKind::Plus => (BinaryOp::Add, 60, 61, None),
            TokenKind::Minus => {
                // Avoid eating a leading `-` on a brand new line as binary subtraction when it's not clearly continuing.
                if tok.leading_newline {
                    return None;
                }
                (BinaryOp::Sub, 60, 61, None)
            }
            TokenKind::Star => (BinaryOp::Mul, 70, 71, None),
            TokenKind::Slash => (BinaryOp::Div, 70, 71, None),
            TokenKind::Percent => (BinaryOp::Mod, 70, 71, None),
            _ => return None,
        };
        Some(entry)
    }

    /// Parses the inside of a delimiter. A brace there cannot start the block of an enclosing
    /// `if`, `while`, `for` or `match` head, so struct literals need no parentheses.
    fn parse_delimited<T>(&mut self, parse: impl FnOnce(&mut Self) -> T) -> T {
        let prev = std::mem::replace(&mut self.allow_struct_lit, true);
        let parsed = parse(self);
        self.allow_struct_lit = prev;
        parsed
    }

    /// The arguments of a call after its `(`, and the span of the `)`.
    fn parse_call_args(&mut self, open: ByteSpan) -> (Vec<Expr>, ByteSpan) {
        self.parse_delimited(|p| {
            let mut args = Vec::new();
            while !p.is_eof() && !p.check(&TokenKind::RParen) {
                args.push(p.parse_call_arg());
                if p.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            (args, p.expect_closing(&TokenKind::RParen, open, "'('"))
        })
    }

    /// One call argument: an expression, or a named argument `name: value`.
    fn parse_call_arg(&mut self) -> Expr {
        let TokenKind::Ident(name) = self.peek_kind().clone() else {
            return self.parse_expr();
        };
        if !matches!(self.peek_offset_kind(1), TokenKind::Colon) {
            return self.parse_expr();
        }
        let name_tok = self.bump();
        self.bump();
        let value = self.parse_expr();
        let span = name_tok.span.merge(value.span);
        Expr {
            kind: ExprKind::NamedArg {
                name: Ident {
                    name,
                    span: name_tok.span,
                },
                value: Box::new(value),
            },
            span,
        }
    }

    /// `lhs` with the postfix operator that follows it, or `lhs` unchanged if none does.
    fn try_parse_postfix(&mut self, lhs: Expr) -> Result<Expr, Expr> {
        match self.peek_kind() {
            TokenKind::LParen if !self.current().leading_newline => {
                let open = self.bump();
                let (args, close) = self.parse_call_args(open.span);
                let span = lhs.span.merge(close);
                Ok(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(lhs),
                        generic_args: Vec::new(),
                        args,
                    },
                    span,
                })
            }
            TokenKind::Lt
                if !self.current().leading_newline
                    && matches!(lhs.kind, ExprKind::Ident(_) | ExprKind::Field { .. })
                    && lhs.span.end == self.current().span.start
                    && self.looks_like_generic_call() =>
            {
                let lt_open = self.bump();
                let mut generic_args = Vec::new();
                while !self.is_eof() && !self.at_generic_close() {
                    let before = self.pos;
                    generic_args.push(self.parse_type());
                    if self.eat(&TokenKind::Comma).is_none() {
                        break;
                    }
                    if self.pos == before {
                        break;
                    }
                }
                self.expect_generic_close(lt_open.span);
                // `Box<str> { value: "a" }`: a struct literal with explicit type arguments.
                if self.check(&TokenKind::LBrace) {
                    let Some(path) = expr_to_path(&lhs) else {
                        return Err(lhs);
                    };
                    return Ok(self.parse_struct_lit_body(path, generic_args));
                }
                // `ident<i64>` without a call: the instantiated function as a value.
                if !self.check(&TokenKind::LParen) || self.current().leading_newline {
                    let span = lhs.span.merge(self.prev_span());
                    return Ok(Expr {
                        kind: ExprKind::Instantiate {
                            base: Box::new(lhs),
                            generic_args,
                        },
                        span,
                    });
                }
                let open = self.bump();
                let (args, close) = self.parse_call_args(open.span);
                let span = lhs.span.merge(close);
                Ok(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(lhs),
                        generic_args,
                        args,
                    },
                    span,
                })
            }
            TokenKind::LBracket if !self.current().leading_newline => {
                let open = self.bump();
                let index = self.parse_delimited(Self::parse_expr);
                let close = self.expect_closing(&TokenKind::RBracket, open.span, "'['");
                let span = lhs.span.merge(close);
                Ok(Expr {
                    kind: ExprKind::Index {
                        base: Box::new(lhs),
                        index: Box::new(index),
                    },
                    span,
                })
            }
            TokenKind::Dot => {
                self.bump();
                let mut lhs = lhs;
                let field = match self.peek_kind().clone() {
                    // The lexer joins the two indexes of `t.0.1` into a number.
                    TokenKind::FloatLit(raw) if is_index_pair(&raw) => {
                        let tok = self.bump();
                        let (outer, inner) = raw.split_once('.').expect("two indexes");
                        let split = tok.span.start + outer.len();
                        let outer = Ident {
                            name: outer.to_string(),
                            span: ByteSpan::new(tok.span.start, split),
                        };
                        let span = lhs.span.merge(outer.span);
                        lhs = Expr {
                            kind: ExprKind::Field {
                                base: Box::new(lhs),
                                field: outer,
                            },
                            span,
                        };
                        Ident {
                            name: inner.to_string(),
                            span: ByteSpan::new(split + 1, tok.span.end),
                        }
                    }
                    TokenKind::IntLit(idx) => {
                        let tok = self.bump();
                        Ident {
                            name: idx,
                            span: tok.span,
                        }
                    }
                    _ => match self.parse_ident("field or method name after '.'") {
                        Some(id) => id,
                        None => Ident {
                            name: "<missing>".to_string(),
                            span: self.current().span,
                        },
                    },
                };
                let span = lhs.span.merge(field.span);
                Ok(Expr {
                    kind: ExprKind::Field {
                        base: Box::new(lhs),
                        field,
                    },
                    span,
                })
            }
            TokenKind::Question if !self.current().leading_newline => {
                let q = self.bump();
                let span = lhs.span.merge(q.span);
                Ok(Expr {
                    kind: ExprKind::Try(Box::new(lhs)),
                    span,
                })
            }
            TokenKind::LBrace
                if self.allow_struct_lit
                    && !self.current().leading_newline
                    && self.looks_like_struct_lit_body() =>
            {
                let Some(path) = expr_to_path(&lhs) else {
                    return Err(lhs);
                };
                Ok(self.parse_struct_lit_body(path, Vec::new()))
            }
            _ => Err(lhs),
        }
    }

    /// The `{ field: value, ... }` of a struct literal, at its `{`.
    fn parse_struct_lit_body(&mut self, path: Path, generic_args: Vec<TypeExpr>) -> Expr {
        let open = self.bump();
        let prev_allow = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let mut fields = Vec::new();
        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            let before = self.pos;
            if let Some(field_name) = self.parse_ident("struct field name") {
                self.expect(&TokenKind::Colon, ErrorCode::E1020);
                let value = self.parse_expr();
                let fspan = field_name.span.merge(value.span);
                fields.push(StructLitField {
                    name: field_name,
                    value,
                    span: fspan,
                });
                self.eat(&TokenKind::Comma);
            } else if self.pos == before {
                self.bump();
            }
        }
        self.allow_struct_lit = prev_allow;
        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        let span = path.span.merge(close);
        Expr {
            kind: ExprKind::StructLit {
                path,
                generic_args,
                fields,
            },
            span,
        }
    }

    fn looks_like_struct_lit_body(&self) -> bool {
        self.struct_lit_body_at(0)
    }

    /// Whether `{}` or `{ name: ...` starts at the token `offset` tokens ahead.
    fn struct_lit_body_at(&self, offset: usize) -> bool {
        matches!(self.peek_offset_kind(offset), TokenKind::LBrace)
            && match self.peek_offset_kind(offset + 1) {
                TokenKind::RBrace => true,
                TokenKind::Ident(_) => {
                    matches!(self.peek_offset_kind(offset + 2), TokenKind::Colon)
                }
                _ => false,
            }
    }

    /// Whether the `<` attached to a name opens type arguments. A `<` after a space compares.
    fn looks_like_generic_call(&self) -> bool {
        if !self.check(&TokenKind::Lt) {
            return false;
        }
        let mut depth: usize = 0;
        let mut offset: usize = 0;
        loop {
            match self.peek_offset_kind(offset) {
                TokenKind::Lt => {
                    depth += 1;
                }
                // `>>` closes two lists.
                kind @ (TokenKind::Gt | TokenKind::Shr) => {
                    let closes = if *kind == TokenKind::Shr { 2 } else { 1 };
                    if depth < closes {
                        return false;
                    }
                    depth -= closes;
                    if depth == 0 {
                        if offset <= 1 {
                            return false;
                        }
                        let after = self.tokens.get(self.pos + offset + 1);
                        // `ident<i64>` ending an expression is a function value: a
                        // comparison chain could not end there.
                        let ends_value = |tok: Option<&Token>| {
                            tok.is_none_or(|tok| {
                                tok.leading_newline
                                    || matches!(
                                        tok.kind,
                                        TokenKind::RParen
                                            | TokenKind::RBracket
                                            | TokenKind::RBrace
                                            | TokenKind::Comma
                                            | TokenKind::Eof
                                    )
                            })
                        };
                        if ends_value(after) {
                            return true;
                        }
                        return match after {
                            Some(tok) if tok.leading_newline => false,
                            Some(tok) if tok.kind == TokenKind::LParen => true,
                            // `Box<str> { value: … }` / `Empty<T> {}`
                            Some(tok) if tok.kind == TokenKind::LBrace => {
                                self.allow_struct_lit
                                    && match self.peek_offset_kind(offset + 2) {
                                        TokenKind::RBrace => true,
                                        TokenKind::Ident(_) => matches!(
                                            self.peek_offset_kind(offset + 3),
                                            TokenKind::Colon
                                        ),
                                        _ => false,
                                    }
                            }
                            _ => false,
                        };
                    }
                }
                TokenKind::Ident(_)
                | TokenKind::Dot
                | TokenKind::Comma
                | TokenKind::LBracket
                | TokenKind::RBracket
                | TokenKind::Question
                | TokenKind::QuestionQuestion
                | TokenKind::Fn
                | TokenKind::Arrow
                | TokenKind::LParen
                | TokenKind::RParen
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::Colon => {}
                _ => return false,
            }
            offset += 1;
        }
    }

    fn parse_prefix_expr(&mut self) -> Expr {
        // Attributes before an expression (a lambda included) are an unsupported target, as
        // on statements: report them and parse the expression they precede.
        if self.starts_attribute() {
            self.reject_attributes("an expression");
        }
        match self.peek_kind().clone() {
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::Async => {
                let async_tok = self.bump();
                let block = self.parse_block();
                let span = async_tok.span.merge(block.span);
                Expr {
                    kind: ExprKind::AsyncBlock(block),
                    span,
                }
            }
            TokenKind::Ffi if matches!(self.peek_offset_kind(1), TokenKind::LBrace) => {
                let ffi_tok = self.bump();
                let block = self.parse_block();
                let span = ffi_tok.span.merge(block.span);
                Expr {
                    kind: ExprKind::FfiBlock(block),
                    span,
                }
            }
            TokenKind::Ffi if matches!(self.peek_offset_kind(1), TokenKind::Dot) => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Ident(Ident {
                        name: "ffi".to_string(),
                        span: tok.span,
                    }),
                    span: tok.span,
                }
            }
            TokenKind::Return => {
                let ret = self.parse_return_stmt();
                Expr {
                    kind: ExprKind::Return(ret.value.map(Box::new)),
                    span: ret.span,
                }
            }
            TokenKind::PipePipe => self.parse_lambda_zero_args(),
            TokenKind::Pipe => self.parse_lambda_expr(),
            TokenKind::LBrace => {
                if self.looks_like_map_lit() {
                    self.parse_map_lit()
                } else {
                    let block = self.parse_block();
                    let span = block.span;
                    Expr {
                        kind: ExprKind::Block(block),
                        span,
                    }
                }
            }
            TokenKind::Not => {
                let op_tok = self.bump();
                let operand = self.parse_expr_bp(80);
                let span = op_tok.span.merge(operand.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        operand: Box::new(operand),
                    },
                    span,
                }
            }
            TokenKind::Minus => {
                let op_tok = self.bump();
                let operand = self.parse_expr_bp(80);
                let span = op_tok.span.merge(operand.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Neg,
                        operand: Box::new(operand),
                    },
                    span,
                }
            }
            TokenKind::Await => {
                let op_tok = self.bump();
                let operand = self.parse_expr_bp(80);
                let span = op_tok.span.merge(operand.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Await,
                        operand: Box::new(operand),
                    },
                    span,
                }
            }
            TokenKind::Tilde => {
                let op_tok = self.bump();
                let operand = self.parse_expr_bp(80);
                let span = op_tok.span.merge(operand.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::BitNot,
                        operand: Box::new(operand),
                    },
                    span,
                }
            }
            TokenKind::Old => self.parse_old_expr(),
            TokenKind::IntLit(v) => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::IntLit(v),
                    span: tok.span,
                }
            }
            TokenKind::FloatLit(v) => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::FloatLit(v),
                    span: tok.span,
                }
            }
            TokenKind::StringLit(v) => {
                let tok = self.bump();
                self.parse_string_or_interp(v, tok.span)
            }
            TokenKind::True => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::BoolLit(true),
                    span: tok.span,
                }
            }
            TokenKind::False => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::BoolLit(false),
                    span: tok.span,
                }
            }
            TokenKind::None => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::NoneLit,
                    span: tok.span,
                }
            }
            TokenKind::Ident(name) => {
                let tok = self.bump();
                if matches!(name.as_str(), "try" | "catch" | "throw" | "finally") {
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1014,
                            format!(
                                "Exception keyword '{name}' does not exist in Avocet; use 'Result<T, E>', '?', and 'match' instead."
                            ),
                        )
                        .with_span(self.source.diagnostic_span(
                            tok.span,
                            SpanRole::Primary,
                            Some(format!("'{name}' is forbidden; Avocet has no exceptions")),
                            true,
                        ))
                        .build(),
                    );
                    return Expr {
                        kind: ExprKind::Error,
                        span: tok.span,
                    };
                }
                if matches!(name.as_str(), "null" | "nil" | "None") {
                    self.diagnostics.push(
                        Diagnostic::builder(
                            ErrorCode::E1013,
                            format!(
                                "'{name}' is forbidden in Avocet; use lowercase 'none' for empty optional values."
                            ),
                        )
                        .with_span(self.source.diagnostic_span(
                            tok.span,
                            SpanRole::Primary,
                            Some(format!("replace '{name}' with 'none'")),
                            true,
                        ))
                        .with_patch(Patch {
                            patch_id: "p1".to_string(),
                            title: format!("Replace '{name}' with 'none'"),
                            strategy: "replace_token".to_string(),
                            confidence: 0.99,
                            safe_auto_apply: true,
                            hint: None,
                            edits: vec![self.source.text_edit(tok.span, "none")],
                        })
                        .build(),
                    );
                    return Expr {
                        kind: ExprKind::NoneLit,
                        span: tok.span,
                    };
                }
                Expr {
                    kind: ExprKind::Ident(Ident {
                        name,
                        span: tok.span,
                    }),
                    span: tok.span,
                }
            }
            TokenKind::LParen => {
                let open = self.bump();
                let prev_allow = self.allow_struct_lit;
                self.allow_struct_lit = true;
                if let Some(close) = self.eat(&TokenKind::RParen) {
                    self.allow_struct_lit = prev_allow;
                    return Expr {
                        kind: ExprKind::TupleLit(Vec::new()),
                        span: open.span.merge(close.span),
                    };
                }
                let first = self.parse_expr();
                let res = if self.eat(&TokenKind::Comma).is_some() {
                    let mut elems = vec![first];
                    while !self.is_eof() && !self.check(&TokenKind::RParen) {
                        elems.push(self.parse_expr());
                        if self.eat(&TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                    let close = self.expect_closing(&TokenKind::RParen, open.span, "'('");
                    Expr {
                        kind: ExprKind::TupleLit(elems),
                        span: open.span.merge(close),
                    }
                } else {
                    let close = self.expect_closing(&TokenKind::RParen, open.span, "'('");
                    Expr {
                        kind: first.kind,
                        span: open.span.merge(close),
                    }
                };
                self.allow_struct_lit = prev_allow;
                res
            }
            TokenKind::LBracket => {
                let open = self.bump();
                let mut elems = Vec::new();
                while !self.is_eof() && !self.check(&TokenKind::RBracket) {
                    elems.push(self.parse_delimited(Self::parse_expr));
                    if self.eat(&TokenKind::Comma).is_none() {
                        break;
                    }
                }
                let close = self.expect_closing(&TokenKind::RBracket, open.span, "'['");
                Expr {
                    kind: ExprKind::ListLit(elems),
                    span: open.span.merge(close),
                }
            }
            _ => {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1023,
                    format!("Expected expression, found {}.", found.kind),
                    found.span,
                    "expected an expression here",
                );
                // Consume unexpected token only if it's not a structural boundary.
                if !matches!(
                    found.kind,
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::Eof
                ) && (!self.is_stmt_or_item_boundary() || self.is_stray_at())
                {
                    self.bump();
                }
                Expr {
                    kind: ExprKind::Error,
                    span: found.span,
                }
            }
        }
    }

    fn looks_like_map_lit(&self) -> bool {
        if !self.check(&TokenKind::LBrace) {
            return false;
        }
        // Explicit empty map literal `{:}`
        if matches!(self.peek_offset_kind(1), TokenKind::Colon) {
            return matches!(self.peek_offset_kind(2), TokenKind::RBrace);
        }
        // Otherwise the first key is an expression that a `:` follows (`{"a": 1}`, `{-1: "a"}`,
        // `{key(1): "a"}`). In a block, a `:` outside delimiters follows only the name of a
        // `let` or `const`, or a closure parameter.
        let mut depth = 0_usize;
        let mut after_operand = false;
        for offset in 1.. {
            let kind = self.peek_offset_kind(offset);
            match kind {
                TokenKind::Eof => return false,
                TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::LBrace if depth > 0 || self.struct_lit_body_at(offset) => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace if depth > 0 => {
                    depth -= 1;
                }
                _ if depth > 0 => {}
                TokenKind::Colon => return after_operand,
                // A `|` that no operand precedes starts a closure.
                TokenKind::Pipe if after_operand => {}
                TokenKind::Dot
                | TokenKind::Question
                | TokenKind::QuestionQuestion
                | TokenKind::Not
                | TokenKind::Tilde
                | TokenKind::Await
                | TokenKind::And
                | TokenKind::Or
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
                | TokenKind::Caret
                | TokenKind::Amp
                | TokenKind::Shl
                | TokenKind::Shr
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::StringLit(_)
                | TokenKind::IntLit(_)
                | TokenKind::FloatLit(_)
                | TokenKind::True
                | TokenKind::False
                | TokenKind::None
                | TokenKind::Ident(_) => {}
                _ => return false,
            }
            after_operand = matches!(
                kind,
                TokenKind::RParen
                    | TokenKind::RBracket
                    | TokenKind::RBrace
                    | TokenKind::Question
                    | TokenKind::StringLit(_)
                    | TokenKind::IntLit(_)
                    | TokenKind::FloatLit(_)
                    | TokenKind::True
                    | TokenKind::False
                    | TokenKind::None
                    | TokenKind::Ident(_)
            );
        }
        false
    }

    fn parse_map_lit(&mut self) -> Expr {
        let open = self.bump();
        let prev_allow = self.allow_struct_lit;
        self.allow_struct_lit = true;

        // Explicit empty map `{:}`
        if self.check(&TokenKind::Colon) && matches!(self.peek_offset_kind(1), TokenKind::RBrace) {
            self.bump();
            let close = self.bump();
            self.allow_struct_lit = prev_allow;
            return Expr {
                kind: ExprKind::MapLit(Vec::new()),
                span: open.span.merge(close.span),
            };
        }

        let mut entries = Vec::new();
        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            let before = self.pos;
            let key = self.parse_expr();
            self.expect(&TokenKind::Colon, ErrorCode::E1020);
            let value = self.parse_expr();
            let span = key.span.merge(value.span);
            entries.push(MapEntry { key, value, span });
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == before {
                self.bump();
            }
        }
        self.allow_struct_lit = prev_allow;
        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        Expr {
            kind: ExprKind::MapLit(entries),
            span: open.span.merge(close),
        }
    }

    fn parse_lambda_zero_args(&mut self) -> Expr {
        let pipes = self.bump();
        let prev_allow = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let body = self.parse_expr();
        self.allow_struct_lit = prev_allow;
        let span = pipes.span.merge(body.span);
        Expr {
            kind: ExprKind::Lambda {
                params: Vec::new(),
                body: Box::new(body),
            },
            span,
        }
    }

    fn parse_lambda_expr(&mut self) -> Expr {
        let open = self.bump();
        let mut params = Vec::new();
        while !self.is_eof() && !self.check(&TokenKind::Pipe) {
            let before = self.pos;
            if let Some(name) = self.parse_ident("lambda parameter name") {
                let (is_mut, ty, end) = if self.eat(&TokenKind::Colon).is_some() {
                    let is_mut = self.eat(&TokenKind::Mut).is_some();
                    let ty = self.parse_type();
                    let end = ty.span;
                    (is_mut, Some(ty), end)
                } else {
                    (false, None, name.span)
                };
                params.push(LambdaParam {
                    span: name.span.merge(end),
                    name,
                    is_mut,
                    ty,
                });
            }
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == before {
                self.bump();
            }
        }
        let closed = self.check(&TokenKind::Pipe);
        let close_span = self.expect_closing(&TokenKind::Pipe, open.span, "'|'");
        let prev_allow = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let body = if !closed && (self.is_eof() || self.is_stmt_or_item_boundary()) {
            Expr {
                kind: ExprKind::Error,
                span: close_span,
            }
        } else {
            self.parse_expr()
        };
        self.allow_struct_lit = prev_allow;
        let span = open.span.merge(body.span);
        Expr {
            kind: ExprKind::Lambda {
                params,
                body: Box::new(body),
            },
            span,
        }
    }

    fn parse_match_expr(&mut self) -> Expr {
        let match_tok = self.bump();
        let scrutinee = if self.check(&TokenKind::LBrace) || self.is_eof() {
            let span = self.current().span;
            self.emit_error(
                ErrorCode::E1023,
                "Expected scrutinee expression after 'match'.",
                span,
                "missing 'match' expression",
            );
            Expr {
                kind: ExprKind::Error,
                span,
            }
        } else {
            self.parse_expr_no_struct_lit()
        };
        let Some(open) = self.expect(&TokenKind::LBrace, ErrorCode::E1024) else {
            return Expr {
                span: match_tok.span.merge(scrutinee.span),
                kind: ExprKind::Match {
                    scrutinee: Box::new(scrutinee),
                    arms: Vec::new(),
                },
            };
        };

        let prev_allow = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let mut arms = Vec::new();

        while !self.is_eof() && !self.check(&TokenKind::RBrace) {
            let before = self.pos;
            let pattern = self.parse_pattern();
            let guard = if self.eat(&TokenKind::If).is_some() {
                Some(self.parse_expr())
            } else {
                None
            };
            if self
                .expect(&TokenKind::FatArrow, ErrorCode::E1020)
                .is_none()
            {
                // Recover to next line or '}' so subsequent arms still parse.
                while !self.is_eof()
                    && !self.check(&TokenKind::RBrace)
                    && !self.current().leading_newline
                {
                    self.bump();
                }
                if self.pos == before {
                    self.bump();
                }
                continue;
            }
            let body = self.parse_expr();
            let arm_span = pattern.span.merge(body.span);
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span: arm_span,
            });
            self.eat(&TokenKind::Comma);
            if self.pos == before {
                self.bump();
            }
        }

        self.allow_struct_lit = prev_allow;
        let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
        Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span: match_tok.span.merge(close),
        }
    }

    fn parse_pattern(&mut self) -> Pattern {
        self.nested(Self::parse_pattern_level)
    }

    fn parse_pattern_level(&mut self) -> Pattern {
        let start = self.current().span;
        match self.peek_kind().clone() {
            TokenKind::Ident(ref s) if s == "_" => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::Wildcard,
                    span: tok.span,
                }
            }
            TokenKind::IntLit(v) => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::IntLit(v),
                    span: tok.span,
                }
            }
            TokenKind::FloatLit(v) => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::FloatLit(v),
                    span: tok.span,
                }
            }
            TokenKind::Minus => {
                let minus = self.bump();
                match self.peek_kind().clone() {
                    TokenKind::IntLit(v) => {
                        let tok = self.bump();
                        Pattern {
                            kind: PatternKind::IntLit(format!("-{v}")),
                            span: minus.span.merge(tok.span),
                        }
                    }
                    TokenKind::FloatLit(v) => {
                        let tok = self.bump();
                        Pattern {
                            kind: PatternKind::FloatLit(format!("-{v}")),
                            span: minus.span.merge(tok.span),
                        }
                    }
                    other => {
                        let found = self.current().clone();
                        self.emit_error(
                            ErrorCode::E1023,
                            format!(
                                "Expected numeric literal after '-' in pattern, found {other}."
                            ),
                            found.span,
                            "expected integer or float literal",
                        );
                        Pattern {
                            kind: PatternKind::Error,
                            span: minus.span.merge(found.span),
                        }
                    }
                }
            }
            TokenKind::StringLit(v) => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::StringLit(v),
                    span: tok.span,
                }
            }
            TokenKind::True => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::BoolLit(true),
                    span: tok.span,
                }
            }
            TokenKind::False => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::BoolLit(false),
                    span: tok.span,
                }
            }
            TokenKind::None => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::NoneLit,
                    span: tok.span,
                }
            }
            TokenKind::LParen => {
                let open = self.bump();
                let mut elems = Vec::new();
                while !self.is_eof() && !self.check(&TokenKind::RParen) {
                    let before = self.pos;
                    elems.push(self.parse_pattern());
                    if self.eat(&TokenKind::Comma).is_none() {
                        break;
                    }
                    if self.pos == before {
                        self.bump();
                    }
                }
                let close = self.expect_closing(&TokenKind::RParen, open.span, "'('");
                Pattern {
                    kind: PatternKind::Tuple(elems),
                    span: open.span.merge(close),
                }
            }
            TokenKind::Ident(_) => {
                let path = self.parse_path().expect("peeked Ident");
                if let Some(open) = self.eat(&TokenKind::LParen) {
                    let mut args = Vec::new();
                    while !self.is_eof() && !self.check(&TokenKind::RParen) {
                        let before = self.pos;
                        args.push(self.parse_pattern());
                        if self.eat(&TokenKind::Comma).is_none() {
                            break;
                        }
                        if self.pos == before {
                            self.bump();
                        }
                    }
                    let close = self.expect_closing(&TokenKind::RParen, open.span, "'('");
                    Pattern {
                        span: start.merge(close),
                        kind: PatternKind::Variant { path, args },
                    }
                } else if let Some(open) = self.eat(&TokenKind::LBrace) {
                    let mut fields = Vec::new();
                    while !self.is_eof() && !self.check(&TokenKind::RBrace) {
                        let before = self.pos;
                        if let Some(fname) = self.parse_ident("pattern field name") {
                            let (pat, end) = if self.eat(&TokenKind::Colon).is_some() {
                                let p = self.parse_pattern();
                                let end = p.span;
                                (Some(p), end)
                            } else {
                                (None, fname.span)
                            };
                            fields.push(FieldPattern {
                                span: fname.span.merge(end),
                                name: fname,
                                pattern: pat,
                            });
                            self.eat(&TokenKind::Comma);
                        } else if self.pos == before {
                            self.bump();
                        }
                    }
                    let close = self.expect_closing(&TokenKind::RBrace, open.span, "'{'");
                    Pattern {
                        span: start.merge(close),
                        kind: PatternKind::Struct { path, fields },
                    }
                } else if path.segments.len() > 1 {
                    let span = path.span;
                    Pattern {
                        kind: PatternKind::Variant {
                            path,
                            args: Vec::new(),
                        },
                        span,
                    }
                } else {
                    let ident = path.segments.into_iter().next().expect("non-empty path");
                    let span = ident.span;
                    Pattern {
                        kind: PatternKind::Ident(ident),
                        span,
                    }
                }
            }
            _ => {
                let found = self.current().clone();
                self.emit_error(
                    ErrorCode::E1023,
                    format!("Expected pattern in 'match' arm, found {}.", found.kind),
                    found.span,
                    "expected a pattern here",
                );
                if !matches!(
                    found.kind,
                    TokenKind::FatArrow | TokenKind::RBrace | TokenKind::Eof
                ) {
                    self.bump();
                }
                Pattern {
                    kind: PatternKind::Error,
                    span: found.span,
                }
            }
        }
    }

    /// An `@` inside an expression that does not begin an attribute on a new line.
    fn is_stray_at(&self) -> bool {
        self.check(&TokenKind::At) && !(self.current().leading_newline && self.starts_attribute())
    }

    fn is_stmt_or_item_boundary(&self) -> bool {
        Self::is_stmt_sync(self.peek_kind())
            || matches!(
                self.peek_kind(),
                TokenKind::Requires | TokenKind::Ensures | TokenKind::Invariant
            )
    }

    fn parse_old_expr(&mut self) -> Expr {
        let old_tok = self.bump();
        let Some(open) = self.eat(&TokenKind::LParen) else {
            let found = self.current().clone();
            if !found.leading_newline
                && !matches!(
                    found.kind,
                    TokenKind::LBrace | TokenKind::RBrace | TokenKind::Eof
                )
            {
                let recovered = self.parse_prefix_expr();
                let raw_inner = self.source.slice(recovered.span).trim().to_string();
                let full_span = old_tok.span.merge(recovered.span);
                self.diagnostics.push(
                    Diagnostic::builder(
                        ErrorCode::E1027,
                        format!("Expected '(' after 'old', found {}.", found.kind),
                    )
                    .with_span(self.source.diagnostic_span(
                        found.span,
                        SpanRole::Primary,
                        Some("expected 'old(<expr>)'".to_string()),
                        true,
                    ))
                    .with_patch(Patch {
                        patch_id: "p1".to_string(),
                        title: format!("Wrap '{raw_inner}' in parentheses: old({raw_inner})"),
                        strategy: "wrap_parens".to_string(),
                        confidence: 0.95,
                        safe_auto_apply: true,
                        hint: None,
                        edits: vec![
                            self.source
                                .text_edit(full_span, format!("old({raw_inner})")),
                        ],
                    })
                    .build(),
                );
                return Expr {
                    kind: ExprKind::Old {
                        raw_text: self.source.slice(full_span).trim().to_string(),
                        inner: Box::new(recovered),
                    },
                    span: full_span,
                };
            }
            self.emit_error(
                ErrorCode::E1027,
                format!("Expected '(' after 'old', found {}.", found.kind),
                found.span,
                "expected 'old(<expr>)'",
            );
            return Expr {
                kind: ExprKind::Error,
                span: old_tok.span,
            };
        };
        let inner = self.parse_delimited(Self::parse_expr);
        let close = self.expect_closing(&TokenKind::RParen, open.span, "'('");
        let span = old_tok.span.merge(close);
        let raw_text = self.source.slice(span).trim().to_string();
        Expr {
            kind: ExprKind::Old {
                inner: Box::new(inner),
                raw_text,
            },
            span,
        }
    }

    fn parse_if_expr(&mut self) -> Expr {
        let if_tok = self.bump();
        let condition = if self.check(&TokenKind::LBrace) || self.is_eof() {
            let span = self.current().span;
            self.emit_error(
                ErrorCode::E1023,
                "Expected condition expression after 'if'.",
                span,
                "missing 'if' condition",
            );
            Expr {
                kind: ExprKind::Error,
                span,
            }
        } else {
            self.parse_expr_no_struct_lit()
        };
        let then_branch = self.parse_block();
        let mut end = then_branch.span;

        let else_branch = if self.eat(&TokenKind::Else).is_some() {
            if self.check(&TokenKind::If) {
                let else_if = self.nested(Self::parse_if_expr);
                end = else_if.span;
                Some(ElseBranch::If(Box::new(else_if)))
            } else {
                let else_block = self.parse_block();
                end = else_block.span;
                Some(ElseBranch::Block(else_block))
            }
        } else {
            None
        };

        // Sanity check unused helper avoidance:
        let _ = self.peek_offset_kind(0);

        Expr {
            kind: ExprKind::If {
                condition: Box::new(condition),
                then_branch,
                else_branch,
            },
            span: if_tok.span.merge(end),
        }
    }

    /// Parses string literals with native `{expr}` / `{expr:fmt}` interpolation and `{{`/`}}` escapes.
    fn parse_string_or_interp(&mut self, fallback_val: String, span: ByteSpan) -> Expr {
        let raw = self.source.slice(span);
        // If string contains no braces at all, fast-path plain StringLit.
        if !raw.contains('{') && !raw.contains('}') {
            return Expr {
                kind: ExprKind::StringLit(fallback_val),
                span,
            };
        }

        let quote = avocet_lexer::string_delimiter(raw);
        let inner_start = span.start + quote.len();
        let inner_end = if raw.len() >= 2 * quote.len() && raw.ends_with(quote) {
            span.end - quote.len()
        } else {
            span.end
        };
        if inner_start > inner_end {
            return Expr {
                kind: ExprKind::StringLit(fallback_val),
                span,
            };
        }

        let content = self.source.content();
        let inner = &content[inner_start..inner_end];
        let mut parts: Vec<StringPart> = Vec::new();
        let mut lit_buf = String::new();
        let mut has_expr = false;

        let mut i = 0usize;
        let bytes = inner.as_bytes();
        while i < inner.len() {
            let ch = inner[i..].chars().next().unwrap();
            match ch {
                '\\' => {
                    // The lexer already reported an invalid escape (`E1005`); keep its text.
                    match avocet_lexer::decode_escape(&inner[i + 1..]) {
                        Ok((ch, len)) => {
                            lit_buf.push(ch);
                            i += 1 + len;
                        }
                        Err((_, len)) => {
                            lit_buf.push_str(&inner[i..i + 1 + len]);
                            i += 1 + len;
                        }
                    }
                }
                '{' => {
                    // Escaped `{{` -> literal `{`
                    if i + 1 < inner.len() && bytes[i + 1] == b'{' {
                        lit_buf.push('{');
                        i += 2;
                        continue;
                    }
                    let open_abs = inner_start + i;
                    let close = avocet_lexer::interpolation_end(&inner[i + 1..]);
                    let j = close.map_or(inner.len(), |offset| i + offset + 2);

                    // `"{xs.join(\",\")}"`: an escaped quote is not a nested string literal.
                    if let Some(rel) = inner[i + 1..j.min(inner.len())].find("\\\"")
                        && !inner[i + 1..i + 1 + rel].contains('"')
                    {
                        let at = inner_start + i + 1 + rel;
                        self.emit_error(
                            ErrorCode::E1030,
                            "Escaped quote inside a string interpolation; write the nested string literal with plain quotes, as in \"{xs.join(\",\")}\".",
                            ByteSpan::new(at, at + 2),
                            "use '\"' here instead of '\\\"'",
                        );
                        break;
                    }

                    if close.is_none() {
                        let err_span = ByteSpan::new(open_abs, inner_end);
                        self.emit_error(
                            ErrorCode::E1030,
                            "Unclosed '{' in string interpolation; expected closing '}' or escape as '{{'.",
                            err_span,
                            "missing closing '}'",
                        );
                        break;
                    }

                    let close_rel = j - 1; // index of `}`
                    let interp_span = ByteSpan::new(open_abs, inner_start + j);
                    let expr_abs_start = inner_start + i + 1;
                    let expr_abs_end = inner_start + close_rel;
                    let segment = &content[expr_abs_start..expr_abs_end];

                    // Split optional top-level `:format_spec`
                    let mut sub_lex =
                        avocet_lexer::lex_range(self.source, expr_abs_start, expr_abs_end);
                    let (expr_end_abs, format_spec) = match find_top_level_colon(&sub_lex.tokens) {
                        Some(colon_abs) => {
                            let colon_rel = colon_abs - expr_abs_start;
                            let spec = segment[colon_rel + 1..].trim().to_string();
                            if spec.is_empty() {
                                self.emit_error(
                                    ErrorCode::E1030,
                                    "Empty format specifier after ':' in string interpolation.",
                                    ByteSpan::new(expr_abs_start + colon_rel, expr_abs_end),
                                    "expected format specifier such as '.2'",
                                );
                            }
                            sub_lex =
                                avocet_lexer::lex_range(self.source, expr_abs_start, colon_abs);
                            (colon_abs, Some(spec))
                        }
                        None => (expr_abs_end, None),
                    };

                    let expr_slice = &content[expr_abs_start..expr_end_abs];
                    if expr_slice.trim().is_empty() {
                        self.emit_error(
                            ErrorCode::E1030,
                            "Empty string interpolation '{}'; expected an expression.",
                            interp_span,
                            "expected expression inside '{...}'",
                        );
                    } else {
                        if !lit_buf.is_empty() {
                            parts.push(StringPart::Literal(std::mem::take(&mut lit_buf)));
                        }
                        let mut sub_parser =
                            Parser::new(self.source, sub_lex.tokens, sub_lex.diagnostics);
                        sub_parser.depth = self.depth;
                        let expr = sub_parser.parse_expr();
                        self.height = self.height.max(sub_parser.height);
                        if let Some(count) = sub_parser.stopped {
                            sub_parser.diagnostics.truncate(count);
                            self.stopped = Some(self.diagnostics.len() + count);
                            self.pos = self.tokens.len() - 1;
                        } else if !sub_parser.is_eof() {
                            let extra = sub_parser.current().clone();
                            sub_parser.emit_error(
                                ErrorCode::E1030,
                                format!("Unexpected {} inside string interpolation.", extra.kind),
                                extra.span,
                                "unexpected token in interpolation",
                            );
                        }
                        self.diagnostics.extend(sub_parser.diagnostics);
                        parts.push(StringPart::Expr {
                            expr: Box::new(expr),
                            format_spec,
                            span: interp_span,
                        });
                        has_expr = true;
                    }

                    i = j;
                }
                '}' => {
                    if i + 1 < inner.len() && bytes[i + 1] == b'}' {
                        lit_buf.push('}');
                        i += 2;
                        continue;
                    }
                    let err_span = ByteSpan::new(inner_start + i, inner_start + i + 1);
                    self.emit_error(
                        ErrorCode::E1030,
                        "Unmatched '}' in string literal; escape literal braces as '}}'.",
                        err_span,
                        "unexpected '}'",
                    );
                    lit_buf.push('}');
                    i += 1;
                }
                other => {
                    lit_buf.push(other);
                    i += other.len_utf8();
                }
            }
        }

        if !has_expr {
            return Expr {
                kind: ExprKind::StringLit(lit_buf),
                span,
            };
        }
        if !lit_buf.is_empty() {
            parts.push(StringPart::Literal(lit_buf));
        }
        Expr {
            kind: ExprKind::StringInterp(parts),
            span,
        }
    }
}

/// Whether a number is spelled like two tuple indexes: digits, one `.`, digits.
fn is_index_pair(raw: &str) -> bool {
    raw.split_once('.').is_some_and(|(outer, inner)| {
        [outer, inner]
            .iter()
            .all(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn expr_to_path(expr: &Expr) -> Option<Path> {
    let mut segments = Vec::new();
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Ident(id) => {
                segments.push(id.clone());
                break;
            }
            ExprKind::Field { base, field } => {
                segments.push(field.clone());
                cur = base;
            }
            _ => return None,
        }
    }
    segments.reverse();
    let span = segments.first()?.span.merge(segments.last()?.span);
    Some(Path { segments, span })
}

fn find_top_level_colon(tokens: &[Token]) -> Option<usize> {
    let mut depth = 0usize;
    for token in tokens {
        match token.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Colon if depth == 0 => return Some(token.span.start),
            _ => {}
        }
    }
    None
}

/// Derives the default namespace alias of a foreign import: the header file stem for C
/// (`"sqlite3.h"` → `sqlite3`, `"sys/stat.h"` → `stat`) and the last dotted segment for Python
/// (`"numpy"` → `numpy`, `"torch.nn"` → `nn`). Non-identifier characters become `_`.
pub fn foreign_default_alias(lang: ForeignLang, source: &str) -> String {
    let tail = match lang {
        ForeignLang::C => {
            let file = source.rsplit(['/', '\\']).next().unwrap_or(source);
            file.split('.').next().unwrap_or(file)
        }
        ForeignLang::Py => source.rsplit('.').next().unwrap_or(source),
    };
    let mut out: String = tail
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}
