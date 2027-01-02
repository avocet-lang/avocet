//! Canonical, idempotent AST formatter ("One Obvious Way") for Avocet (`.avo`).

use std::cmp::Reverse;
use std::collections::HashSet;
use std::ops::Range;

use avocet_diag::{ByteSpan, Diagnostic, SourceFile};
use avocet_lexer::TokenKind;

use crate::ast::{
    AssertStmt, AssignOp, AssignStmt, AttrArg, AttrValue, Attribute, BinaryOp, Block, ConstDecl,
    ContractClause, ContractKind, DeferStmt, ElseBranch, EnumDecl, EnumVariant, EnumVariantKind,
    Expr, ExprKind, ExternFnDecl, FieldPattern, FnDecl, FnSignature, ForStmt, GenericBound, Ident,
    ImplDecl, Item, LambdaParam, LetStmt, MapEntry, MatchArm, Param, Path, Pattern, PatternKind,
    Program, ReturnStmt, Stmt, StringPart, StructDecl, StructField, StructLitField, TestDecl,
    TraitDecl, TypeExpr, TypeKind, UnaryOp, UseDecl, WhileStmt,
};

/// Parses and formats an Avocet source file into canonical form.
///
/// Refuses to format files containing lexical or syntax errors so broken code is never mangled.
/// A source whose line endings are all CRLF keeps them. Otherwise the formatter writes LF, and
/// comments and multiline strings keep the endings they contain.
pub fn format_source(source: &SourceFile) -> Result<String, Vec<Diagnostic>> {
    let parsed = crate::parse(source);
    if parsed.has_errors() {
        return Err(parsed.diagnostics);
    }
    if source.content().starts_with("#!") && !source.content().contains('\n') {
        return Ok(source.content().to_owned());
    }
    let lexed = avocet_lexer::lex(source);
    let mut f = Formatter::new();
    f.source_text = source.content();
    f.comments = collect_comments(source, lexed.comments);
    f.multiline_strings = lexed
        .tokens
        .iter()
        .filter(|token| {
            matches!(&token.kind, TokenKind::StringLit(_))
                && source.slice(token.span).starts_with("\"\"\"")
        })
        .map(|token| token.span)
        .collect();
    let formatted = f.render(&parsed.program);
    if uses_only_crlf(source.content()) {
        return Ok(formatted.replace("\r\n", "\n").replace('\n', "\r\n"));
    }
    Ok(formatted)
}

fn uses_only_crlf(text: &str) -> bool {
    let crlf = text.matches("\r\n").count();
    crlf > 0 && crlf == text.matches('\n').count()
}

/// A source comment (including documentation comments) kept verbatim by `avocet fmt`.
struct FmtComment {
    start: usize,
    text: String,
    /// `true` when only whitespace precedes the comment on its line.
    own_line: bool,
}

impl FmtComment {
    /// Whether code can follow the comment on its line.
    fn is_inline(&self) -> bool {
        self.text.starts_with("/*") && !self.text.contains('\n')
    }

    fn is_documentation(&self) -> bool {
        let text = &self.text;
        (text.starts_with("///") && !text.starts_with("////"))
            || (text.starts_with("/**") && !text.starts_with("/***") && text != "/**/")
    }
}

/// Indices of the comments between two delimited items that stay beside an item.
struct InlineComments {
    trailing: Range<usize>,
    leading: Range<usize>,
    /// Another comment in the gap needs its own line or the end of a line.
    needs_lines: bool,
}

#[derive(Clone, Copy)]
struct Delimiters {
    open: char,
    close: char,
    /// A space inside each delimiter on one line.
    padded: bool,
    /// A single item keeps its trailing comma on one line.
    single_comma: bool,
}

impl Delimiters {
    const fn new(open: char, close: char) -> Self {
        Self {
            open,
            close,
            padded: false,
            single_comma: false,
        }
    }
}

const PARENS: Delimiters = Delimiters::new('(', ')');
const BRACKETS: Delimiters = Delimiters::new('[', ']');
const MAP_BRACES: Delimiters = Delimiters::new('{', '}');
const BRACES: Delimiters = Delimiters {
    padded: true,
    ..MAP_BRACES
};
const TUPLE: Delimiters = Delimiters {
    single_comma: true,
    ..PARENS
};

fn collect_comments(source: &SourceFile, comments: Vec<ByteSpan>) -> Vec<FmtComment> {
    let text = source.content();
    comments
        .into_iter()
        .map(|span| {
            let line_start = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
            FmtComment {
                start: span.start,
                text: text[span.start..span.end].to_string(),
                own_line: text[line_start..span.start].trim().is_empty(),
            }
        })
        .collect()
}

/// Formats a parsed Avocet AST `Program` into canonical, idempotent source text.
pub fn format_program(program: &Program) -> String {
    Formatter::new().render(program)
}

/// Lines longer than this are split at their delimited items.
const MAX_LINE: usize = 100;

/// Delimited items written on one line, as byte offsets in the output.
#[derive(Clone, Copy)]
struct FlatItems {
    /// Source region, which identifies the list between passes.
    region: (usize, usize),
    /// Offset of the opening delimiter.
    start: usize,
    /// Offset after the closing delimiter.
    end: usize,
    count: usize,
}

struct Formatter<'a> {
    out: String,
    indent: usize,
    source_text: &'a str,
    /// Comments still to be written, in source order (empty for [`format_program`]).
    comments: Vec<FmtComment>,
    multiline_strings: Vec<ByteSpan>,
    next_comment: usize,
    last_comment_end: usize,
    /// Lists on one line, in the order they end. Lists in string interpolations are left out.
    flat: Vec<FlatItems>,
    /// Source regions of the lists to write with one item per line because of [`MAX_LINE`].
    split: HashSet<(usize, usize)>,
    /// Output offsets where a comment follows code. Comments do not count towards the width.
    trailing_comments: Vec<usize>,
    in_string: bool,
    /// Inside a condition or another expression that a block follows, where the parser reads the
    /// brace of a struct literal without parentheses as that block.
    before_block: bool,
    /// Where that expression starts in the output. The parser reads a brace there as the block.
    header_start: usize,
}

impl Formatter<'_> {
    fn new() -> Self {
        Self {
            out: String::new(),
            indent: 0,
            source_text: "",
            comments: Vec::new(),
            multiline_strings: Vec::new(),
            next_comment: 0,
            last_comment_end: 0,
            flat: Vec::new(),
            split: HashSet::new(),
            trailing_comments: Vec::new(),
            in_string: false,
            before_block: false,
            header_start: 0,
        }
    }

    /// Formats `program`, splitting lists from the outside in until every line that can fit in
    /// [`MAX_LINE`] does. The number of passes is limited by how deeply lists nest.
    fn render(mut self, program: &Program) -> String {
        loop {
            self.fmt_program(program);
            self.flush_comments_before(usize::MAX);
            let known = self.split.len();
            let long = self.lists_on_long_lines();
            self.split.extend(long);
            if self.split.len() == known {
                return self.finish();
            }
            self.out.clear();
            self.flat.clear();
            self.trailing_comments.clear();
            (self.next_comment, self.last_comment_end) = (0, 0);
        }
    }

    /// Picks one list to split for each line longer than [`MAX_LINE`].
    fn lists_on_long_lines(&self) -> Vec<(usize, usize)> {
        let mut by_start = self.flat.clone();
        by_start.sort_by_key(|list| (list.start, Reverse(list.end)));
        let mut found = Vec::new();
        let mut start = 0;
        for line in self.out.split('\n') {
            let comment = self.trailing_comments.partition_point(|&at| at < start);
            let end = self
                .trailing_comments
                .get(comment)
                .map_or(start + line.len(), |&at| at.min(start + line.len()));
            if self.out[start..end].chars().count() > MAX_LINE {
                // Lists that began on an earlier line and end here, then those that begin here.
                let ending = self.flat.partition_point(|list| list.end <= start)
                    ..self.flat.partition_point(|list| list.end <= end);
                let starting = by_start.partition_point(|list| list.start < start)
                    ..by_start.partition_point(|list| list.start < end);
                let mut lists: Vec<_> = self.flat[ending]
                    .iter()
                    .filter(|list| list.start < start)
                    .copied()
                    .collect();
                lists.sort_by_key(|list| list.start);
                lists.extend_from_slice(&by_start[starting]);
                found.extend(self.pick_list(&lists, start..end));
            }
            start += line.len() + 1;
        }
        found
    }

    /// Chooses the outermost list that takes the most of `line`. `lists` is sorted by start,
    /// with an enclosing list before the lists inside it.
    fn pick_list(&self, lists: &[FlatItems], line: Range<usize>) -> Option<(usize, usize)> {
        let mut outermost: Vec<Range<usize>> = Vec::new();
        for (i, list) in lists.iter().enumerate() {
            match outermost.last_mut() {
                Some(last) if list.end <= lists[last.start].end => last.end = i + 1,
                _ => outermost.push(i..i + 1),
            }
        }
        let width = |list: &FlatItems| list.end.min(line.end) - list.start.max(line.start);
        outermost.sort_by_key(|group| Reverse(width(&lists[group.start])));
        outermost.into_iter().find_map(|group| {
            let (list, inside) = (lists[group.start], &lists[group.start + 1..group.end]);
            if list.count > 1 {
                return Some(list.region);
            }
            // `Ok(Report { ... })` splits the list that ends the only item, not the call.
            let last = inside.iter().position(|inner| {
                self.out[inner.end..list.end - 1]
                    .chars()
                    .all(|c| matches!(c, ' ' | '?'))
            });
            // Nothing follows the list at `last`, so the lists before it are the rest.
            last.and_then(|i| self.pick_list(&inside[i..], line.clone()))
                .or_else(|| self.only_item_fits(list).then_some(list.region))
                .or_else(|| self.pick_list(&inside[..last.unwrap_or(inside.len())], line.clone()))
        })
    }

    /// Whether the only item of `list` fits on a line of its own.
    fn only_item_fits(&self, list: FlatItems) -> bool {
        let item = self.out[list.start + 1..list.end - 1].trim();
        let line = self.out[..list.start].rfind('\n').map_or(0, |i| i + 1);
        let indent = self.out[line..].len() - self.out[line..].trim_start_matches(' ').len();
        list.count == 1 && !item.contains('\n') && indent + 4 + item.chars().count() < MAX_LINE
    }

    fn finish(mut self) -> String {
        while self.out.ends_with('\n') {
            self.out.pop();
        }
        if !self.out.is_empty() {
            self.out.push('\n');
        }
        self.out
    }

    fn push(&mut self, s: &str) {
        self.out.push_str(s);
    }

    fn push_char(&mut self, c: char) {
        self.out.push(c);
    }

    fn newline(&mut self) {
        self.out.push('\n');
    }

    /// Preserves one source blank line between sibling nodes. Consecutive blank lines collapse
    /// to one, and `format_program` ignores blank lines because it has no source text.
    fn preserve_blank_line_between(&mut self, previous_end: usize, next_start: usize) {
        if previous_end >= next_start {
            return;
        }
        let Some(gap) = self.source_text.get(previous_end..next_start) else {
            return;
        };
        // `flush_comments_before` keeps the blank lines around comments.
        if self
            .comments
            .iter()
            .any(|comment| previous_end <= comment.start && comment.start < next_start)
        {
            return;
        }
        let lines: Vec<_> = gap.split('\n').collect();
        if lines
            .iter()
            .skip(1)
            .take(lines.len().saturating_sub(2))
            .any(|line| line.trim().is_empty())
        {
            self.newline();
        }
    }

    /// Whether a blank line precedes the comment or node at `pos` in the source. A blank line
    /// right after an opening delimiter does not count.
    fn has_blank_line_before(&self, pos: usize) -> bool {
        let Some(before) = self.source_text.get(..pos) else {
            return false;
        };
        let code = before.trim_end();
        if before[code.len()..].matches('\n').count() < 2 {
            return false;
        }
        !code.is_empty() && (self.ends_in_comment(code) || !code.ends_with(['{', '[', '(']))
    }

    /// Whether `code`, a prefix of the source, ends with a comment.
    fn ends_in_comment(&self, code: &str) -> bool {
        let next = self.comments.partition_point(|c| c.start < code.len());
        next.checked_sub(1).is_some_and(|i| {
            let comment = &self.comments[i];
            code.len() <= comment.start + comment.text.len()
        })
    }

    /// Ends the current line and leaves one blank line.
    fn separate(&mut self) {
        while !self.out.ends_with("\n\n") {
            self.newline();
        }
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    /// Writes every pending comment that starts before byte `pos` of the source. A comment
    /// that followed code on its line stays at the end of the line just written; the others
    /// get their own lines at the current indentation. Called at item, statement, field and
    /// arm boundaries and between delimited items, so a comment elsewhere in a multi-line
    /// expression moves to the next boundary but is never dropped. One blank line before or
    /// after a comment is kept, except between a documentation comment and its declaration.
    fn flush_comments_before(&mut self, pos: usize) {
        let first = self.next_comment;
        while let Some(c) = self.comments.get(self.next_comment) {
            if c.start >= pos {
                break;
            }
            let text = c.text.clone();
            let own_line = c.own_line;
            let separated = self.has_blank_line_before(c.start);
            self.next_comment += 1;
            let trailing_newlines = self.out.len() - self.out.trim_end_matches('\n').len();
            // Formatting can collapse several source lines into one. Only attach a comment
            // if code has been written since the last comment, so a line comment cannot hide it.
            if !own_line && self.out.trim_end().len() > self.last_comment_end {
                self.out.truncate(self.out.len() - trailing_newlines);
                self.trailing_comments.push(self.out.len());
                self.out.push(' ');
                self.out.push_str(&text);
                self.last_comment_end = self.out.len();
                for _ in 0..trailing_newlines.max(1) {
                    self.out.push('\n');
                }
            } else {
                if !self.out.is_empty() && trailing_newlines == 0 {
                    self.out.push('\n');
                }
                if separated && !self.out.is_empty() {
                    self.separate();
                }
                self.write_indent();
                self.out.push_str(&text);
                self.last_comment_end = self.out.len();
                self.out.push('\n');
            }
        }
        if first < self.next_comment
            && !self.comments[self.next_comment - 1].is_documentation()
            && self.has_blank_line_before(pos)
            && self.ends_in_comment(self.source_text[..pos].trim_end())
        {
            self.separate();
        }
    }

    /// Writes delimited items on one line, or one item per line with a trailing comma when the
    /// line is too long or a comment in `region` would otherwise leave the delimiters. `/* */` comments that share a
    /// line with their item stay beside it and do not split the line.
    fn fmt_items<T>(
        &mut self,
        items: &[T],
        delimiters: Delimiters,
        region: Range<usize>,
        span: impl Fn(&T) -> ByteSpan,
        write: impl Fn(&mut Self, &T),
    ) {
        let gaps: Vec<Range<usize>> = (0..=items.len())
            .map(|i| {
                let start = i
                    .checked_sub(1)
                    .map_or(region.start, |i| span(&items[i]).end);
                start..items.get(i).map_or(region.end, |item| span(item).start)
            })
            .collect();
        let inline: Vec<InlineComments> = gaps
            .iter()
            .enumerate()
            .map(|(i, gap)| self.inline_comments(gap, i > 0, i < items.len()))
            .collect();

        let id = (region.start, region.end);
        if !self.split.contains(&id) && inline.iter().all(|comments| !comments.needs_lines) {
            let start = self.out.len();
            let saved = (self.next_comment, self.last_comment_end);
            let recorded = (self.flat.len(), self.trailing_comments.len());
            if self.fmt_items_on_one_line(items, delimiters, &gaps, &inline, &write) {
                if !items.is_empty() && !self.in_string {
                    self.flat.push(FlatItems {
                        region: id,
                        start,
                        end: self.out.len(),
                        count: items.len(),
                    });
                }
                return;
            }
            self.out.truncate(start);
            (self.next_comment, self.last_comment_end) = saved;
            self.flat.truncate(recorded.0);
            self.trailing_comments.truncate(recorded.1);
        }

        self.push_char(delimiters.open);
        self.newline();
        self.indent += 1;
        for (i, item) in items.iter().enumerate() {
            let leading = &inline[i].leading;
            if i > 0 {
                self.preserve_blank_line_between(gaps[i].start, gaps[i].end);
            }
            let start = self.comments.get(leading.start);
            let start = start.filter(|_| !leading.is_empty()).map(|c| c.start);
            self.flush_comments_before(start.unwrap_or(gaps[i].end));
            self.write_indent();
            self.push_leading(leading);
            write(self, item);
            self.push_trailing(&inline[i + 1].trailing);
            self.push_char(',');
            self.newline();
        }
        self.flush_comments_before(region.end);
        self.indent -= 1;
        self.write_indent();
        self.push_char(delimiters.close);
    }

    /// Returns `false` when a comment inside an item could not be written with that item.
    fn fmt_items_on_one_line<T>(
        &mut self,
        items: &[T],
        delimiters: Delimiters,
        gaps: &[Range<usize>],
        inline: &[InlineComments],
        write: &impl Fn(&mut Self, &T),
    ) -> bool {
        self.push_char(delimiters.open);
        if delimiters.padded && !items.is_empty() {
            self.push_char(' ');
        }
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.push_leading(&inline[i].leading);
            write(self, item);
            self.push_trailing(&inline[i + 1].trailing);
            let end = inline[i + 1].trailing.end;
            if self.next_comment < end
                && self.comments[self.next_comment..end]
                    .iter()
                    .any(|c| gaps[0].start <= c.start)
            {
                return false;
            }
        }
        if delimiters.single_comma && items.len() == 1 {
            self.push_char(',');
        }
        if delimiters.padded && !items.is_empty() {
            self.push_char(' ');
        }
        self.push_char(delimiters.close);
        true
    }

    /// Finds the comments in `gap` that can stay on the line of the item before or after it.
    fn inline_comments(&self, gap: &Range<usize>, after: bool, before: bool) -> InlineComments {
        let first = self.comments.partition_point(|c| c.start < gap.start);
        let last = self.comments.partition_point(|c| c.start < gap.end);
        let comments = &self.comments[first.min(last)..last];
        let same_item = |start: usize, end: usize| {
            self.source_text
                .get(start..end)
                .is_some_and(|text| !text.contains(['\n', ',']))
        };
        let trailing = comments
            .iter()
            .take_while(|c| after && c.is_inline() && same_item(gap.start, c.start))
            .count();
        let leading = comments[trailing..]
            .iter()
            .rev()
            .take_while(|c| before && c.is_inline() && same_item(c.start + c.text.len(), gap.end))
            .count();
        InlineComments {
            trailing: first..first + trailing,
            leading: last - leading..last,
            needs_lines: trailing + leading < comments.len(),
        }
    }

    fn push_leading(&mut self, comments: &Range<usize>) {
        if self.next_comment == comments.start {
            for i in comments.clone() {
                let text = self.comments[i].text.clone();
                self.push(&text);
                self.push_char(' ');
            }
            self.next_comment = comments.end;
        }
    }

    fn push_trailing(&mut self, comments: &Range<usize>) {
        if self.next_comment == comments.start {
            for i in comments.clone() {
                let text = self.comments[i].text.clone();
                self.push_char(' ');
                self.push(&text);
            }
            self.next_comment = comments.end;
        }
    }

    /// Offset of the first `delimiter` at or after `start` that is not in a comment.
    fn delimiter_after(&self, start: usize, delimiter: char) -> usize {
        let text = self.source_text.get(start..).unwrap_or_default();
        text.match_indices(delimiter)
            .map(|(offset, _)| start + offset)
            .find(|&at| {
                let next = self.comments.partition_point(|c| c.start <= at);
                next.checked_sub(1).is_none_or(|i| {
                    let comment = &self.comments[i];
                    at >= comment.start + comment.text.len()
                })
            })
            .unwrap_or(start)
    }

    fn fmt_program(&mut self, program: &Program) {
        for (i, item) in program.items.iter().enumerate() {
            if let Some(previous) = i.checked_sub(1).map(|i| &program.items[i]) {
                self.newline();
                // Runs of `use` or `const` keep the grouping of the source.
                if matches!(
                    (previous, item),
                    (Item::Use(_), Item::Use(_)) | (Item::Const(_), Item::Const(_))
                ) {
                    self.preserve_blank_line_between(item_end(previous), item_start(item));
                } else {
                    self.newline();
                }
            }
            self.flush_comments_before(item_start(item));
            self.fmt_item(item);
        }
    }

    fn fmt_item(&mut self, item: &Item) {
        let (attrs, decl_start) = item_attributes(item);
        self.fmt_attributes(attrs, decl_start);
        match item {
            Item::Use(u) => self.fmt_use(u),
            Item::Const(c) => self.fmt_const(c),
            Item::Struct(s) => self.fmt_struct(s, false),
            Item::Enum(e) => self.fmt_enum(e),
            Item::Trait(t) => self.fmt_trait(t),
            Item::Impl(imp) => self.fmt_impl(imp),
            Item::Fn(f) => self.fmt_fn(f),
            Item::ExternFn(f) => self.fmt_extern_fn(f),
            Item::ExternStruct(s) => self.fmt_struct(s, true),
            Item::Test(t) => self.fmt_test(t),
        }
    }

    /// Writes declaration attributes one per line, sorted by name, with arguments in their
    /// canonical order (RFC-0020). Comments between and inside the attributes move with the
    /// attribute or argument they belong to; duplicates are kept for HIR to report.
    fn fmt_attributes(&mut self, attrs: &[Attribute], decl_start: usize) {
        if attrs.is_empty() {
            return;
        }
        let region_end = decl_start;
        let mut region = Vec::new();
        while let Some(comment) = self.comments.get(self.next_comment) {
            if comment.start >= region_end {
                break;
            }
            region.push(self.next_comment);
            self.next_comment += 1;
        }
        let comments: Vec<&FmtComment> = region.iter().map(|&i| &self.comments[i]).collect();
        let (outer, inner): (Vec<_>, Vec<_>) = comments.into_iter().partition(|comment| {
            !attrs
                .iter()
                .any(|attr| attr.span.start <= comment.start && comment.start < attr.span.end)
        });
        let spans: Vec<_> = attrs
            .iter()
            .map(|attr| (attr.span.start, attr.span.end))
            .collect();
        let (attached, tail) = attach_comments(&spans, outer);
        let rendered: Vec<Vec<String>> = attrs
            .iter()
            .map(|attr| {
                let inside = inner
                    .iter()
                    .copied()
                    .filter(|c| attr.span.start <= c.start && c.start < attr.span.end)
                    .collect();
                self.render_attribute(attr, inside)
            })
            .collect();

        let mut order: Vec<usize> = (0..attrs.len()).collect();
        order.sort_by(|&a, &b| attrs[a].name.name.cmp(&attrs[b].name.name));
        for i in order {
            for text in &attached[i].leading {
                self.write_comment_line(text);
            }
            for (line_no, line) in rendered[i].iter().enumerate() {
                if line_no > 0 {
                    self.newline();
                }
                self.write_indent();
                self.push(line);
            }
            if let Some(text) = &attached[i].trailing {
                self.push_char(' ');
                self.push(text);
                self.last_comment_end = self.out.len();
            }
            self.newline();
        }
        for text in &tail {
            self.write_comment_line(text);
        }
    }

    fn write_comment_line(&mut self, text: &str) {
        self.write_indent();
        self.push(text);
        self.last_comment_end = self.out.len();
        self.newline();
    }

    /// Renders one attribute as lines without indentation. Arguments with comments, or a line
    /// longer than [`MAX_ATTRIBUTE_LINE`], use one argument per line with a trailing comma.
    fn render_attribute(&self, attr: &Attribute, comments: Vec<&FmtComment>) -> Vec<String> {
        let head = format!("@{}", attr.name.name);
        if !attr.has_parens {
            return vec![head];
        }
        let mut args: Vec<&AttrArg> = attr.args.iter().collect();
        args.sort_by_key(|arg| crate::attributes::argument_rank(&attr.name.name, &arg.key.name));
        let one_line = format!(
            "{head}({})",
            args.iter()
                .map(|arg| self.render_attribute_arg(arg))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if comments.is_empty() && self.indent * 4 + one_line.len() <= MAX_ATTRIBUTE_LINE {
            return vec![one_line];
        }

        let spans: Vec<_> = args
            .iter()
            .map(|arg| (arg.span.start, arg.span.end))
            .collect();
        // `attach_comments` expects spans in source order; map back to the sorted order after.
        let mut by_source: Vec<usize> = (0..args.len()).collect();
        by_source.sort_by_key(|&i| spans[i].0);
        let source_spans: Vec<_> = by_source.iter().map(|&i| spans[i]).collect();
        let (attached_by_source, tail) = attach_comments(&source_spans, comments);
        let mut attached: Vec<AttachedComments> = args.iter().map(|_| Default::default()).collect();
        for (pos, comments) in attached_by_source.into_iter().enumerate() {
            attached[by_source[pos]] = comments;
        }

        let mut lines = vec![format!("{head}(")];
        for (arg, comments) in args.iter().zip(attached) {
            lines.extend(
                comments
                    .leading
                    .into_iter()
                    .map(|text| format!("    {text}")),
            );
            let mut line = format!("    {},", self.render_attribute_arg(arg));
            if let Some(text) = comments.trailing {
                line.push(' ');
                line.push_str(&text);
            }
            lines.push(line);
        }
        lines.extend(tail.into_iter().map(|text| format!("    {text}")));
        lines.push(")".to_string());
        lines
    }

    fn render_attribute_arg(&self, arg: &AttrArg) -> String {
        let spelled = self
            .source_text
            .get(arg.value_span.start..arg.value_span.end)
            .filter(|text| !text.is_empty());
        let value = match (spelled, &arg.value) {
            (Some(text), _) => text.to_string(),
            (None, AttrValue::Str(text)) => {
                let mut f = Formatter::new();
                f.fmt_escaped_string(text);
                f.out
            }
            (None, AttrValue::Interpolated | AttrValue::Invalid) => "\"\"".to_string(),
        };
        format!("{}: {value}", arg.key.name)
    }

    fn fmt_extern_fn(&mut self, f: &ExternFnDecl) {
        self.write_indent();
        if f.is_pub {
            self.push("pub ");
        }
        self.push("extern ");
        if f.signature.is_async {
            self.push("async ");
        }
        self.push("fn ");
        self.push(&f.signature.name.name);
        self.fmt_generic_params(&f.signature.generic_params, &f.signature.generic_bounds);
        self.fmt_param_list(f.signature.name.span.end, &f.signature.params);
        if let Some(ret) = &f.signature.return_type {
            self.push(" -> ");
            self.fmt_type(ret);
        }
        self.fmt_contracts(&f.signature.contracts);
    }

    fn fmt_use(&mut self, u: &UseDecl) {
        self.write_indent();
        self.push("use ");
        if let Some(foreign) = &u.foreign {
            self.push(foreign.lang.keyword());
            self.push_char(' ');
            self.fmt_escaped_string(&foreign.source);
        } else {
            self.fmt_path(&u.path);
        }
        if let Some(alias) = &u.alias {
            self.push(" as ");
            self.push(&alias.name);
        }
    }

    fn fmt_const(&mut self, c: &ConstDecl) {
        self.write_indent();
        if c.is_pub {
            self.push("pub ");
        }
        self.push("const ");
        self.push(&c.name.name);
        self.push(": ");
        self.fmt_type(&c.ty);
        self.push(" = ");
        self.fmt_expr(&c.value);
    }

    fn fmt_generic_params(&mut self, params: &[Ident], bounds: &[GenericBound]) {
        if params.is_empty() {
            return;
        }
        self.push_char('<');
        for (i, g) in params.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.push(&g.name);
            if let Some(b) = bounds.iter().find(|b| b.param.name == g.name)
                && !b.traits.is_empty()
            {
                self.push(": ");
                for (j, tp) in b.traits.iter().enumerate() {
                    if j > 0 {
                        self.push(" + ");
                    }
                    self.fmt_path(tp);
                }
            }
        }
        self.push_char('>');
    }

    fn fmt_struct(&mut self, s: &StructDecl, is_extern: bool) {
        self.write_indent();
        if s.is_pub {
            self.push("pub ");
        }
        if is_extern {
            self.push("extern ");
        }
        self.push("struct ");
        self.push(&s.name.name);
        self.fmt_generic_params(&s.generic_params, &s.generic_bounds);
        if s.fields.is_empty() && s.invariants.is_empty() {
            self.push(" {}");
            return;
        }
        self.push(" {\n");
        self.indent += 1;
        let mut previous_end = None;
        for f in &s.fields {
            let start = attributes_start(&f.attrs, f.span.start);
            if let Some(previous_end) = previous_end {
                self.preserve_blank_line_between(previous_end, start);
            }
            self.flush_comments_before(start);
            self.fmt_attributes(&f.attrs, f.span.start);
            self.write_indent();
            self.fmt_struct_field(f);
            self.newline();
            previous_end = Some(f.span.end);
        }
        for inv in &s.invariants {
            if let Some(previous_end) = previous_end {
                self.preserve_blank_line_between(previous_end, inv.span.start);
            }
            self.flush_comments_before(inv.span.start);
            self.write_indent();
            self.push("invariant ");
            self.fmt_expr(&inv.condition);
            self.newline();
            previous_end = Some(inv.span.end);
        }
        self.flush_comments_before(s.span.end);
        self.indent -= 1;
        self.write_indent();
        self.push_char('}');
    }

    fn fmt_struct_field(&mut self, f: &StructField) {
        if f.is_pub {
            self.push("pub ");
        }
        self.push(&f.name.name);
        self.push(": ");
        self.fmt_type(&f.ty);
        if let Some(def) = &f.default {
            self.push(" = ");
            self.fmt_expr(def);
        }
    }

    fn fmt_enum(&mut self, e: &EnumDecl) {
        self.write_indent();
        if e.is_pub {
            self.push("pub ");
        }
        self.push("enum ");
        self.push(&e.name.name);
        self.fmt_generic_params(&e.generic_params, &e.generic_bounds);
        if e.variants.is_empty() {
            self.push(" {}");
            return;
        }
        self.push(" {\n");
        self.indent += 1;
        let mut previous_end = None;
        for v in &e.variants {
            let start = attributes_start(&v.attrs, v.span.start);
            if let Some(previous_end) = previous_end {
                self.preserve_blank_line_between(previous_end, start);
            }
            self.flush_comments_before(start);
            self.fmt_attributes(&v.attrs, v.span.start);
            self.write_indent();
            self.fmt_enum_variant(v);
            self.newline();
            previous_end = Some(v.span.end);
        }
        self.flush_comments_before(e.span.end);
        self.indent -= 1;
        self.write_indent();
        self.push_char('}');
    }

    fn fmt_enum_variant(&mut self, v: &EnumVariant) {
        self.push(&v.name.name);
        match &v.kind {
            EnumVariantKind::Unit => {}
            EnumVariantKind::Tuple(tys) => {
                let region = v.name.span.end..v.span.end;
                self.fmt_items(tys, PARENS, region, |t| t.span, Self::fmt_type);
            }
            EnumVariantKind::Struct(fields) => {
                if fields.is_empty() {
                    self.push(" {}");
                } else {
                    self.push_char(' ');
                    let region = v.name.span.end..v.span.end;
                    self.fmt_items(fields, BRACES, region, |f| f.span, Self::fmt_struct_field);
                }
            }
        }
    }

    fn fmt_trait(&mut self, t: &TraitDecl) {
        self.write_indent();
        if t.is_pub {
            self.push("pub ");
        }
        self.push("trait ");
        self.push(&t.name.name);
        self.fmt_generic_params(&t.generic_params, &t.generic_bounds);
        if t.methods.is_empty() {
            self.push(" {}");
            return;
        }
        self.push(" {\n");
        self.indent += 1;
        let mut previous_end = None;
        for m in &t.methods {
            let start = attributes_start(&m.attrs, m.span.start);
            if let Some(previous_end) = previous_end {
                self.preserve_blank_line_between(previous_end, start);
            }
            self.flush_comments_before(start);
            self.fmt_attributes(&m.attrs, m.span.start);
            self.fmt_fn_signature(m);
            self.newline();
            previous_end = Some(m.span.end);
        }
        self.flush_comments_before(t.span.end);
        self.indent -= 1;
        self.write_indent();
        self.push_char('}');
    }

    fn fmt_fn_signature(&mut self, m: &FnSignature) {
        self.write_indent();
        if m.is_async {
            self.push("async ");
        }
        self.push("fn ");
        self.push(&m.name.name);
        self.fmt_generic_params(&m.generic_params, &m.generic_bounds);
        self.fmt_param_list(m.name.span.end, &m.params);
        if let Some(ret) = &m.return_type {
            self.push(" -> ");
            self.fmt_type(ret);
        }
        self.fmt_contracts(&m.contracts);
    }

    fn fmt_impl(&mut self, imp: &ImplDecl) {
        self.write_indent();
        self.push("impl");
        self.fmt_generic_params(&imp.generic_params, &imp.generic_bounds);
        self.push_char(' ');
        if let Some(tpath) = &imp.trait_path {
            self.fmt_path(tpath);
            if !imp.trait_generic_args.is_empty() {
                self.push_char('<');
                for (i, a) in imp.trait_generic_args.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_type(a);
                }
                self.push_char('>');
            }
            self.push(" for ");
        }
        self.fmt_type(&imp.target_type);
        if imp.methods.is_empty() {
            self.push(" {}");
            return;
        }
        self.push(" {\n");
        self.indent += 1;
        for (i, m) in imp.methods.iter().enumerate() {
            if i > 0 {
                self.newline();
            }
            self.flush_comments_before(attributes_start(&m.attrs, m.span.start));
            self.fmt_attributes(&m.attrs, m.span.start);
            self.fmt_fn(m);
            self.newline();
        }
        self.flush_comments_before(imp.span.end);
        self.indent -= 1;
        self.write_indent();
        self.push_char('}');
    }

    fn fmt_fn(&mut self, f: &FnDecl) {
        self.write_indent();
        if f.is_pub {
            self.push("pub ");
        }
        if f.is_async {
            self.push("async ");
        }
        self.push("fn ");
        self.push(&f.name.name);
        self.fmt_generic_params(&f.generic_params, &f.generic_bounds);
        self.fmt_param_list(f.name.span.end, &f.params);
        if let Some(ret) = &f.return_type {
            self.push(" -> ");
            self.fmt_type(ret);
        }
        if f.contracts.is_empty() {
            self.push_char(' ');
            self.fmt_block(&f.body);
        } else {
            self.fmt_contracts(&f.contracts);
            self.newline();
            self.flush_comments_before(f.body.span.start);
            self.write_indent();
            self.fmt_block(&f.body);
        }
    }

    fn fmt_param_list(&mut self, name_end: usize, params: &[Param]) {
        let from = self.delimiter_after(name_end, '(');
        let last = params.last().map_or(from, |p| p.span.end);
        let end = self.delimiter_after(last, ')') + 1;
        self.fmt_items(params, PARENS, from..end, |p| p.span, Self::fmt_param);
    }

    fn fmt_param(&mut self, p: &Param) {
        if p.is_self && matches!(p.ty.kind, TypeKind::SelfType) {
            if p.is_mut {
                self.push("mut self");
            } else {
                self.push("self");
            }
            return;
        }
        self.push(&p.name.name);
        self.push(": ");
        if p.is_mut {
            self.push("mut ");
        }
        self.fmt_type(&p.ty);
        if let Some(def) = &p.default {
            self.push(" = ");
            self.fmt_expr(def);
        }
    }

    fn fmt_contracts(&mut self, contracts: &[ContractClause]) {
        for c in contracts {
            self.newline();
            self.indent += 1;
            self.flush_comments_before(c.span.start);
            self.write_indent();
            match c.kind {
                ContractKind::Requires => self.push("requires "),
                ContractKind::Ensures => self.push("ensures "),
            }
            self.fmt_before_block(true, |f| f.fmt_expr(&c.condition));
            self.indent -= 1;
        }
    }

    fn fmt_test(&mut self, t: &TestDecl) {
        self.write_indent();
        self.push("test ");
        self.fmt_escaped_string(&t.name);
        self.push_char(' ');
        self.fmt_block(&t.body);
    }

    fn fmt_path(&mut self, path: &Path) {
        for (i, seg) in path.segments.iter().enumerate() {
            if i > 0 {
                self.push_char('.');
            }
            self.push(&seg.name);
        }
    }

    fn fmt_type(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeKind::Named { path, generic_args } => {
                self.fmt_path(path);
                if !generic_args.is_empty() {
                    self.push_char('<');
                    for (i, a) in generic_args.iter().enumerate() {
                        if i > 0 {
                            self.push(", ");
                        }
                        self.fmt_type(a);
                    }
                    self.push_char('>');
                }
            }
            TypeKind::SelfType => self.push("Self"),
            TypeKind::List(inner) => {
                self.push_char('[');
                self.fmt_type(inner);
                self.push_char(']');
            }
            TypeKind::Map { key, value } => {
                self.push_char('{');
                self.fmt_type(key);
                self.push(": ");
                self.fmt_type(value);
                self.push_char('}');
            }
            TypeKind::Tuple(elems) => {
                self.push_char('(');
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_type(e);
                }
                if elems.len() == 1 {
                    self.push_char(',');
                }
                self.push_char(')');
            }
            TypeKind::Optional(inner)
                if matches!(inner.kind, TypeKind::Fn { .. } | TypeKind::Optional(_)) =>
            {
                self.push_char('(');
                self.fmt_type(inner);
                self.push(")?");
            }
            TypeKind::Optional(inner) => {
                self.fmt_type(inner);
                self.push_char('?');
            }
            TypeKind::Fn {
                params,
                return_type,
            } => {
                self.push("fn(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_type(p);
                }
                self.push_char(')');
                if let Some(ret) = return_type {
                    self.push(" -> ");
                    self.fmt_type(ret);
                }
            }
            TypeKind::Mut(inner) => {
                self.push("mut ");
                self.fmt_type(inner);
            }
            TypeKind::Error => self.push("<error>"),
        }
    }

    fn fmt_block(&mut self, block: &Block) {
        if block.stmts.is_empty() && block.tail_expr.is_none() {
            self.push("{}");
            return;
        }
        self.push("{\n");
        self.indent += 1;
        let mut previous_end = None;
        for stmt in &block.stmts {
            if let Some(previous_end) = previous_end {
                self.preserve_blank_line_between(previous_end, stmt_start(stmt));
            }
            self.flush_comments_before(stmt_start(stmt));
            self.fmt_stmt(stmt);
            self.newline();
            previous_end = Some(stmt_end(stmt));
        }
        if let Some(tail) = &block.tail_expr {
            if let Some(previous_end) = previous_end {
                self.preserve_blank_line_between(previous_end, tail.span.start);
            }
            self.flush_comments_before(tail.span.start);
            self.write_indent();
            self.fmt_expr(tail);
            self.newline();
        }
        self.flush_comments_before(block.span.end);
        self.indent -= 1;
        self.write_indent();
        self.push_char('}');
    }

    fn fmt_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let(l) => self.fmt_let_stmt(l),
            Stmt::Const(c) => self.fmt_const(c),
            Stmt::Return(r) => self.fmt_return_stmt(r),
            Stmt::Assert(a) => self.fmt_assert_stmt(a),
            Stmt::While(w) => self.fmt_while_stmt(w),
            Stmt::For(f) => self.fmt_for_stmt(f),
            Stmt::Defer(d) => self.fmt_defer_stmt(d),
            Stmt::Assign(a) => self.fmt_assign_stmt(a),
            Stmt::Expr(e) => {
                self.write_indent();
                self.fmt_expr(e);
            }
        }
    }

    fn fmt_let_stmt(&mut self, l: &LetStmt) {
        self.write_indent();
        self.push("let ");
        if l.is_mut {
            self.push("mut ");
        }
        match &l.pattern {
            Some(pattern) => self.fmt_pattern(pattern),
            None => self.push(&l.name.name),
        }
        if let Some(ty) = &l.ty {
            self.push(": ");
            self.fmt_type(ty);
        }
        self.push(" = ");
        self.fmt_expr(&l.value);
    }

    fn fmt_return_stmt(&mut self, r: &ReturnStmt) {
        self.write_indent();
        self.push("return");
        if let Some(val) = &r.value {
            self.push_char(' ');
            self.fmt_expr(val);
        }
    }

    fn fmt_assert_stmt(&mut self, a: &AssertStmt) {
        self.write_indent();
        self.push("assert ");
        self.fmt_expr(&a.condition);
        if let Some(msg) = &a.message {
            self.push(", ");
            self.fmt_expr(msg);
        }
    }

    fn fmt_while_stmt(&mut self, w: &WhileStmt) {
        self.write_indent();
        self.push("while ");
        self.fmt_before_block(true, |f| f.fmt_expr(&w.condition));
        self.push_char(' ');
        self.fmt_block(&w.body);
    }

    fn fmt_for_stmt(&mut self, f: &ForStmt) {
        self.write_indent();
        self.push("for ");
        self.fmt_pattern(&f.pattern);
        self.push(" in ");
        self.fmt_before_block(true, |fmt| fmt.fmt_expr(&f.iterable));
        self.push_char(' ');
        self.fmt_block(&f.body);
    }

    fn fmt_defer_stmt(&mut self, d: &DeferStmt) {
        self.write_indent();
        self.push("defer ");
        self.fmt_expr(&d.body);
    }

    fn fmt_assign_stmt(&mut self, a: &AssignStmt) {
        self.write_indent();
        self.fmt_expr(&a.target);
        match a.op {
            AssignOp::Assign => self.push(" = "),
            AssignOp::AddAssign => self.push(" += "),
            AssignOp::SubAssign => self.push(" -= "),
            AssignOp::MulAssign => self.push(" *= "),
            AssignOp::DivAssign => self.push(" /= "),
            AssignOp::ModAssign => self.push(" %= "),
            AssignOp::BitAndAssign => self.push(" &= "),
            AssignOp::BitXorAssign => self.push(" ^= "),
            AssignOp::BitOrAssign => self.push(" |= "),
            AssignOp::ShlAssign => self.push(" <<= "),
            AssignOp::ShrAssign => self.push(" >>= "),
        }
        self.fmt_expr(&a.value);
    }

    /// Runs `write` with [`Self::before_block`] set to `before_block`.
    fn fmt_before_block(&mut self, before_block: bool, write: impl FnOnce(&mut Self)) {
        let outer = (self.before_block, self.header_start);
        if before_block {
            self.header_start = self.out.len();
        }
        self.before_block = before_block;
        write(self);
        (self.before_block, self.header_start) = outer;
    }

    fn fmt_expr(&mut self, expr: &Expr) {
        // Delimiters, closures and match arms allow struct literals again.
        if self.before_block {
            let starts_header = self.out.len() == self.header_start;
            match &expr.kind {
                ExprKind::MapLit(_) | ExprKind::Block(_) if starts_header => {
                    self.push_char('(');
                    self.fmt_before_block(false, |f| f.fmt_expr(expr));
                    return self.push_char(')');
                }
                ExprKind::StructLit { .. } => {
                    self.push_char('(');
                    self.fmt_before_block(false, |f| f.fmt_expr(expr));
                    return self.push_char(')');
                }
                ExprKind::ListLit(_)
                | ExprKind::TupleLit(_)
                | ExprKind::MapLit(_)
                | ExprKind::Lambda { .. } => {
                    return self.fmt_before_block(false, |f| f.fmt_expr(expr));
                }
                _ => {}
            }
        }
        if matches!(
            &expr.kind,
            ExprKind::StringLit(_) | ExprKind::StringInterp(_)
        ) && self.keep_multiline_string(expr.span)
        {
            return;
        }
        match &expr.kind {
            ExprKind::IntLit(v) | ExprKind::FloatLit(v) => self.push(v),
            ExprKind::StringLit(v) => self.fmt_escaped_string(v),
            ExprKind::StringInterp(parts) => {
                // Interpolations are parsed separately from the outer token stream. Keep the
                // original spelling when an interpolation can contain a comment.
                if parts.iter().any(|part| {
                    matches!(part, StringPart::Expr { span, .. } if self.source_text
                        .get(span.start..span.end)
                        .is_some_and(|text| text.contains("/*") || text.contains("//")))
                }) {
                    self.out
                        .push_str(&self.source_text[expr.span.start..expr.span.end]);
                } else {
                    self.fmt_string_interp(parts);
                }
            }
            ExprKind::BoolLit(b) => self.push(if *b { "true" } else { "false" }),
            ExprKind::NoneLit => self.push("none"),
            ExprKind::Ident(id) => self.push(&id.name),
            ExprKind::ListLit(elems) => {
                let region = expr.span.start..expr.span.end;
                self.fmt_items(elems, BRACKETS, region, |e| e.span, Self::fmt_expr);
            }
            ExprKind::MapLit(entries) => {
                if entries.is_empty() {
                    self.push("{:}");
                } else {
                    let region = expr.span.start..expr.span.end;
                    self.fmt_items(entries, MAP_BRACES, region, |e| e.span, Self::fmt_map_entry);
                }
            }
            ExprKind::TupleLit(elems) => {
                let region = expr.span.start..expr.span.end;
                self.fmt_items(elems, TUPLE, region, |e| e.span, Self::fmt_expr);
            }
            ExprKind::StructLit {
                path,
                generic_args,
                fields,
            } => {
                self.fmt_path(path);
                if !generic_args.is_empty() {
                    self.push_char('<');
                    for (i, g) in generic_args.iter().enumerate() {
                        if i > 0 {
                            self.push(", ");
                        }
                        self.fmt_type(g);
                    }
                    self.push_char('>');
                }
                self.push_char(' ');
                let from = generic_args.last().map_or(path.span.end, |g| g.span.end);
                let region = from..expr.span.end;
                self.fmt_items(
                    fields,
                    BRACES,
                    region,
                    |f| f.span,
                    Self::fmt_struct_lit_field,
                );
            }
            ExprKind::Lambda { params, body } => self.fmt_lambda(params, body),
            ExprKind::Match { scrutinee, arms } => {
                self.fmt_match(scrutinee, arms, expr.span.end);
            }
            ExprKind::Unary { op, operand } => {
                match op {
                    UnaryOp::Not => self.push("not "),
                    UnaryOp::Neg => self.push_char('-'),
                    UnaryOp::Await => self.push("await "),
                    UnaryOp::BitNot => self.push_char('~'),
                }
                let need_parens = expr_prec(operand) < 80;
                if need_parens {
                    self.push_char('(');
                }
                self.fmt_expr(operand);
                if need_parens {
                    self.push_char(')');
                }
            }
            ExprKind::Binary { op, left, right } => {
                let p = binary_prec(*op);
                let left_parens = expr_prec(left) < p;
                if left_parens {
                    self.push_char('(');
                }
                self.fmt_expr(left);
                if left_parens {
                    self.push_char(')');
                }

                self.push_char(' ');
                self.push(binary_op_str(*op));
                self.push_char(' ');

                let right_parens = expr_prec(right) <= p;
                if right_parens {
                    self.push_char('(');
                }
                self.fmt_expr(right);
                if right_parens {
                    self.push_char(')');
                }
            }
            ExprKind::Range { start, end, step } => {
                self.fmt_range_bound(start);
                self.push("..");
                self.fmt_range_bound(end);
                if let Some(step) = step {
                    self.push(" by ");
                    self.fmt_range_bound(step);
                }
            }
            ExprKind::Call {
                callee,
                generic_args,
                args,
            } => {
                let need_parens = expr_prec(callee) < 90;
                if need_parens {
                    self.push_char('(');
                }
                self.fmt_expr(callee);
                if need_parens {
                    self.push_char(')');
                }
                if !generic_args.is_empty() {
                    self.push_char('<');
                    for (i, g) in generic_args.iter().enumerate() {
                        if i > 0 {
                            self.push(", ");
                        }
                        self.fmt_type(g);
                    }
                    self.push_char('>');
                }
                let from = generic_args.last().map_or(callee.span.end, |g| g.span.end);
                let region = from..expr.span.end;
                self.fmt_before_block(false, |f| {
                    f.fmt_items(args, PARENS, region, |a| a.span, Self::fmt_expr);
                });
            }
            ExprKind::NamedArg { name, value } => {
                self.push(&name.name);
                self.push(": ");
                self.fmt_expr(value);
            }
            ExprKind::Instantiate { base, generic_args } => {
                self.fmt_expr(base);
                self.push_char('<');
                for (i, g) in generic_args.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_type(g);
                }
                self.push_char('>');
            }
            ExprKind::Field { base, field } => {
                let need_parens = expr_prec(base) < 90;
                if need_parens {
                    self.push_char('(');
                }
                self.fmt_expr(base);
                if need_parens {
                    self.push_char(')');
                }
                self.push_char('.');
                self.push(&field.name);
            }
            ExprKind::Index { base, index } => {
                let need_parens = expr_prec(base) < 90;
                if need_parens {
                    self.push_char('(');
                }
                self.fmt_expr(base);
                if need_parens {
                    self.push_char(')');
                }
                self.push_char('[');
                self.fmt_before_block(false, |f| f.fmt_expr(index));
                self.push_char(']');
            }
            ExprKind::Try(inner) => {
                let need_parens = expr_prec(inner) < 90;
                if need_parens {
                    self.push_char('(');
                }
                self.fmt_expr(inner);
                if need_parens {
                    self.push_char(')');
                }
                self.push_char('?');
            }
            ExprKind::Old { inner, .. } => {
                self.push("old(");
                self.fmt_before_block(false, |f| f.fmt_expr(inner));
                self.push_char(')');
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.push("if ");
                self.fmt_before_block(true, |f| f.fmt_expr(condition));
                self.push_char(' ');
                self.fmt_block(then_branch);
                if let Some(eb) = else_branch {
                    self.push(" else ");
                    match eb {
                        ElseBranch::Block(b) => self.fmt_block(b),
                        ElseBranch::If(e) => self.fmt_expr(e),
                    }
                }
            }
            ExprKind::Block(b) => self.fmt_block(b),
            ExprKind::AsyncBlock(b) => {
                self.push("async ");
                self.fmt_block(b);
            }
            ExprKind::FfiBlock(b) => {
                self.push("ffi ");
                self.fmt_block(b);
            }
            ExprKind::Return(value) => {
                self.push("return");
                if let Some(v) = value {
                    self.push_char(' ');
                    self.fmt_expr(v);
                }
            }
            ExprKind::Error => self.push("<error>"),
        }
    }

    /// A bound or step of a range. `..` binds more tightly than some binary operators.
    fn fmt_range_bound(&mut self, bound: &Expr) {
        let parens = expr_prec(bound) <= 56;
        if parens {
            self.push_char('(');
        }
        self.fmt_expr(bound);
        if parens {
            self.push_char(')');
        }
    }

    fn fmt_struct_lit_field(&mut self, f: &StructLitField) {
        self.push(&f.name.name);
        self.push(": ");
        self.fmt_expr(&f.value);
    }

    fn fmt_map_entry(&mut self, e: &MapEntry) {
        self.fmt_expr(&e.key);
        self.push(": ");
        self.fmt_expr(&e.value);
    }

    fn fmt_lambda(&mut self, params: &[LambdaParam], body: &Expr) {
        if params.is_empty() {
            self.push("|| ");
        } else {
            self.push_char('|');
            for (i, p) in params.iter().enumerate() {
                if i > 0 {
                    self.push(", ");
                }
                self.push(&p.name.name);
                if let Some(ty) = &p.ty {
                    self.push(": ");
                    if p.is_mut {
                        self.push("mut ");
                    }
                    self.fmt_type(ty);
                }
            }
            self.push("| ");
        }
        self.fmt_expr(body);
    }

    fn fmt_match(&mut self, scrutinee: &Expr, arms: &[MatchArm], end: usize) {
        self.push("match ");
        self.fmt_before_block(true, |f| f.fmt_expr(scrutinee));
        if arms.is_empty() {
            self.push(" {}");
            return;
        }
        self.push(" {\n");
        self.indent += 1;
        let mut previous_end = None;
        let outer = std::mem::replace(&mut self.before_block, false);
        for arm in arms {
            if let Some(previous_end) = previous_end {
                self.preserve_blank_line_between(previous_end, arm.span.start);
            }
            self.flush_comments_before(arm.span.start);
            self.write_indent();
            self.fmt_pattern(&arm.pattern);
            if let Some(guard) = &arm.guard {
                self.push(" if ");
                self.fmt_expr(guard);
            }
            self.push(" => ");
            self.fmt_expr(&arm.body);
            self.newline();
            previous_end = Some(arm.span.end);
        }
        self.before_block = outer;
        self.flush_comments_before(end);
        self.indent -= 1;
        self.write_indent();
        self.push_char('}');
    }

    fn fmt_pattern(&mut self, pat: &Pattern) {
        match &pat.kind {
            PatternKind::Wildcard => self.push_char('_'),
            PatternKind::IntLit(v) | PatternKind::FloatLit(v) => self.push(v),
            PatternKind::StringLit(v) => {
                if !self.keep_multiline_string(pat.span) {
                    self.fmt_escaped_string(v);
                }
            }
            PatternKind::BoolLit(b) => self.push(if *b { "true" } else { "false" }),
            PatternKind::NoneLit => self.push("none"),
            PatternKind::Ident(id) => self.push(&id.name),
            PatternKind::Tuple(elems) => {
                let region = pat.span.start..pat.span.end;
                self.fmt_items(elems, PARENS, region, |e| e.span, Self::fmt_pattern);
            }
            PatternKind::Variant { path, args } => {
                self.fmt_path(path);
                if !args.is_empty() {
                    let region = path.span.end..pat.span.end;
                    self.fmt_items(args, PARENS, region, |a| a.span, Self::fmt_pattern);
                }
            }
            PatternKind::Struct { path, fields } => {
                self.fmt_path(path);
                if fields.is_empty() {
                    self.push(" {}");
                } else {
                    self.push_char(' ');
                    let region = path.span.end..pat.span.end;
                    self.fmt_items(fields, BRACES, region, |f| f.span, Self::fmt_field_pattern);
                }
            }
            PatternKind::Error => self.push("<error>"),
        }
    }

    fn fmt_field_pattern(&mut self, f: &FieldPattern) {
        self.push(&f.name.name);
        if let Some(pat) = &f.pattern {
            self.push(": ");
            self.fmt_pattern(pat);
        }
    }

    fn keep_multiline_string(&mut self, span: ByteSpan) -> bool {
        let index = self
            .multiline_strings
            .partition_point(|literal| literal.start < span.start);
        if let Some(literal) = self.multiline_strings.get(index)
            && literal.end <= span.end
        {
            self.out
                .push_str(&self.source_text[literal.start..literal.end]);
            return true;
        }
        false
    }

    fn fmt_escaped_string(&mut self, s: &str) {
        self.push_char('"');
        self.push_escaped_str_body(s);
        self.push_char('"');
    }

    fn push_escaped_str_body(&mut self, s: &str) {
        for ch in s.chars() {
            match ch {
                '\\' => self.push("\\\\"),
                '"' => self.push("\\\""),
                '\n' => self.push("\\n"),
                '\r' => self.push("\\r"),
                '\t' => self.push("\\t"),
                '\0' => self.push("\\0"),
                '{' => self.push("{{"),
                '}' => self.push("}}"),
                // Other control characters have no visible form; `\u{...}` is canonical.
                other if other.is_control() => self.push(&format!("\\u{{{:X}}}", u32::from(other))),
                other => self.push_char(other),
            }
        }
    }

    fn fmt_string_interp(&mut self, parts: &[StringPart]) {
        let in_string = std::mem::replace(&mut self.in_string, true);
        self.push_char('"');
        for part in parts {
            match part {
                StringPart::Literal(lit) => self.push_escaped_str_body(lit),
                StringPart::Expr {
                    expr, format_spec, ..
                } => {
                    self.push_char('{');
                    self.fmt_expr(expr);
                    if let Some(spec) = format_spec {
                        self.push_char(':');
                        self.push(spec);
                    }
                    self.push_char('}');
                }
            }
        }
        self.push_char('"');
        self.in_string = in_string;
    }
}

/// Source offset where `item` begins: its first attribute, or its first token.
fn item_start(item: &Item) -> usize {
    let (attrs, decl_start) = item_attributes(item);
    attributes_start(attrs, decl_start)
}

/// Attributes of `item` and the offset of the declaration's first token after them.
fn item_attributes(item: &Item) -> (&[Attribute], usize) {
    match item {
        Item::Use(u) => (&u.attrs, u.span.start),
        Item::Const(c) => (&c.attrs, c.span.start),
        Item::Struct(s) | Item::ExternStruct(s) => (&s.attrs, s.span.start),
        Item::Enum(e) => (&e.attrs, e.span.start),
        Item::Trait(t) => (&t.attrs, t.span.start),
        Item::Impl(i) => (&i.attrs, i.span.start),
        Item::Fn(f) => (&f.attrs, f.span.start),
        Item::ExternFn(f) => (&f.signature.attrs, f.span.start),
        Item::Test(t) => (&t.attrs, t.span.start),
    }
}

/// Offset of the first attribute, or `decl_start` when there is none.
fn attributes_start(attrs: &[Attribute], decl_start: usize) -> usize {
    attrs
        .first()
        .map_or(decl_start, |attr| attr.span.start.min(decl_start))
}

/// Attribute lines longer than this are written with one argument per line.
const MAX_ATTRIBUTE_LINE: usize = 100;

/// Comments that move with one attribute or argument when `avocet fmt` sorts them.
#[derive(Default)]
struct AttachedComments {
    leading: Vec<String>,
    trailing: Option<String>,
}

/// Distributes `comments` over `spans` (sorted by source position): an own-line comment leads
/// the next span, a comment after code trails the previous span, and the rest stay in `tail`.
fn attach_comments(
    spans: &[(usize, usize)],
    comments: Vec<&FmtComment>,
) -> (Vec<AttachedComments>, Vec<String>) {
    let mut attached: Vec<AttachedComments> = spans.iter().map(|_| Default::default()).collect();
    let mut tail = Vec::new();
    for comment in comments {
        let previous = spans.iter().rposition(|&(_, end)| end <= comment.start);
        let next = spans.iter().position(|&(start, _)| start > comment.start);
        match (comment.own_line, previous, next) {
            (false, Some(i), _) if attached[i].trailing.is_none() => {
                attached[i].trailing = Some(comment.text.clone());
            }
            (_, _, Some(i)) => attached[i].leading.push(comment.text.clone()),
            _ => tail.push(comment.text.clone()),
        }
    }
    (attached, tail)
}

/// Source offset where `item` ends (its last token).
const fn item_end(item: &Item) -> usize {
    match item {
        Item::Use(u) => u.span.end,
        Item::Const(c) => c.span.end,
        Item::Struct(s) | Item::ExternStruct(s) => s.span.end,
        Item::Enum(e) => e.span.end,
        Item::Trait(t) => t.span.end,
        Item::Impl(i) => i.span.end,
        Item::Fn(f) => f.span.end,
        Item::ExternFn(f) => f.span.end,
        Item::Test(t) => t.span.end,
    }
}

/// Source offset where `stmt` begins (its first token).
const fn stmt_start(stmt: &Stmt) -> usize {
    match stmt {
        Stmt::Let(s) => s.span.start,
        Stmt::Const(s) => s.span.start,
        Stmt::Return(s) => s.span.start,
        Stmt::Assert(s) => s.span.start,
        Stmt::While(s) => s.span.start,
        Stmt::For(s) => s.span.start,
        Stmt::Defer(s) => s.span.start,
        Stmt::Assign(s) => s.span.start,
        Stmt::Expr(e) => e.span.start,
    }
}

/// Source offset where `stmt` ends (its last token).
const fn stmt_end(stmt: &Stmt) -> usize {
    match stmt {
        Stmt::Let(s) => s.span.end,
        Stmt::Const(s) => s.span.end,
        Stmt::Return(s) => s.span.end,
        Stmt::Assert(s) => s.span.end,
        Stmt::While(s) => s.span.end,
        Stmt::For(s) => s.span.end,
        Stmt::Defer(s) => s.span.end,
        Stmt::Assign(s) => s.span.end,
        Stmt::Expr(e) => e.span.end,
    }
}

const fn binary_prec(op: BinaryOp) -> u8 {
    match op {
        BinaryOp::Coalesce => 10,
        BinaryOp::Or => 20,
        BinaryOp::And => 30,
        BinaryOp::Eq | BinaryOp::Ne => 40,
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => 50,
        BinaryOp::BitOr => 52,
        BinaryOp::BitXor => 53,
        BinaryOp::BitAnd => 54,
        BinaryOp::Shl | BinaryOp::Shr => 55,
        BinaryOp::Add | BinaryOp::Sub => 60,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => 70,
    }
}

const fn binary_op_str(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Coalesce => "??",
        BinaryOp::Or => "or",
        BinaryOp::And => "and",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitXor => "^",
        BinaryOp::BitOr => "|",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
    }
}

const fn expr_prec(expr: &Expr) -> u8 {
    match &expr.kind {
        ExprKind::Binary { op, .. } => binary_prec(*op),
        ExprKind::Range { .. } => 56,
        ExprKind::Lambda { .. } => 5,
        ExprKind::Unary { .. } => 80,
        ExprKind::Call { .. }
        | ExprKind::Instantiate { .. }
        | ExprKind::Field { .. }
        | ExprKind::Index { .. }
        | ExprKind::Try(_) => 90,
        _ => 100,
    }
}
