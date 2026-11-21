//! Block-level Markdown model for the ticket spec editor.
//!
//! The drawer used to edit a spec in a raw `Textarea`; a WYSIWYG editor needs a
//! block model first. This module is that model and nothing else: no rendering,
//! no CommonMark parser, no dependency.
//!
//! The contract that makes block-by-block editing safe is the round-trip:
//!
//! ```text
//! Document::parse(source).to_markdown() == source
//! ```
//!
//! Every block keeps its *exact* source (Markdown markers included) and the
//! exact whitespace that follows it ([`Block::separator`]), so concatenating
//! `source + separator` reproduces the input byte for byte, including trailing
//! blank lines and indentation.
//!
//! The scanner is deliberately small: ATX headings, bullet/ordered/task lists,
//! quotes, fenced code and thematic breaks. Everything else — tables, HTML,
//! setext headings — stays paragraph text. Fenced code is atomic: blank lines
//! and `#` lines inside it never split it.
//!
//! Offsets are byte offsets into [`Document::source`] and every boundary falls
//! on a UTF-8 character boundary, so `&doc.source[block.start..block.end]` is
//! always valid, including on accented text and emoji. No user input is ever
//! indexed without a bound check.

use std::ops::Range;

/// Kind of a top-level Markdown block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// ATX heading: 1 to 6 `#` followed by a space or the end of the line.
    Heading { level: u8 },
    /// Consecutive non-blank lines that do not open another block.
    Paragraph,
    /// `- `, `* ` or `+ ` item. Each item is its own block.
    BulletItem { indent: usize },
    /// `12. ` item. Each item is its own block.
    OrderedItem { indent: usize, number: u32 },
    /// `- [ ] ` or `- [x] ` item.
    TaskItem { indent: usize, checked: bool },
    /// Consecutive lines starting with `>`.
    Quote,
    /// Fenced code block: `fence` is the opening run (```` ``` ```` or
    /// `~~~`), `info` is the language written after it.
    CodeBlock { fence: String, info: String },
    /// `---`, `***` or `___` (three or more of the same character).
    ThematicBreak,
}

impl BlockKind {
    /// Marker that opens a block of this kind.
    ///
    /// Used by the editor when it creates a block from scratch: the source of a
    /// fresh block is its prefix, so the caret lands after the marker.
    pub fn prefix(&self) -> String {
        match self {
            BlockKind::Heading { level } => {
                let level = usize::from((*level).clamp(1, 6));
                format!("{} ", "#".repeat(level))
            }
            BlockKind::Paragraph => String::new(),
            BlockKind::BulletItem { .. } => "- ".to_string(),
            BlockKind::OrderedItem { number, .. } => format!("{number}. "),
            BlockKind::TaskItem { checked, .. } => {
                if *checked {
                    "- [x] ".to_string()
                } else {
                    "- [ ] ".to_string()
                }
            }
            BlockKind::Quote => "> ".to_string(),
            BlockKind::CodeBlock { fence, info } => format!("{fence}{info}"),
            BlockKind::ThematicBreak => "---".to_string(),
        }
    }

    /// Kind of the block created when the user presses Enter at the end of this
    /// one: a list item continues its own list, anything else falls back to a
    /// paragraph.
    pub fn continuation(&self) -> BlockKind {
        match self {
            BlockKind::BulletItem { indent } => BlockKind::BulletItem { indent: *indent },
            BlockKind::OrderedItem { indent, number } => BlockKind::OrderedItem {
                indent: *indent,
                number: number.saturating_add(1),
            },
            BlockKind::TaskItem { indent, .. } => BlockKind::TaskItem {
                indent: *indent,
                checked: false,
            },
            _ => BlockKind::Paragraph,
        }
    }

    /// Whether the block is fenced code (rendered verbatim, never inline).
    pub fn is_code(&self) -> bool {
        matches!(self, BlockKind::CodeBlock { .. })
    }
}

/// A top-level Markdown block and the exact slice of the document it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Parsed kind, derived from `source`.
    pub kind: BlockKind,
    /// Exact block text, Markdown markers included.
    pub source: String,
    /// Byte offset of `source` in [`Document::source`].
    pub start: usize,
    /// `start + source.len()`.
    pub end: usize,
    /// Exact whitespace between this block and the next one (`"\n"`, `"\n\n"`
    /// or `""` at the end of the document).
    pub separator: String,
}

/// A parsed Markdown document: the original text plus its blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// Exact source text.
    pub source: String,
    /// Blocks in document order; never empty after [`Document::parse`].
    pub blocks: Vec<Block>,
}

impl Document {
    /// Scan `source` into blocks.
    ///
    /// An empty document still yields one empty [`BlockKind::Paragraph`] so the
    /// editor always has a caret target. Leading blank lines are kept: they are
    /// prepended to the first block's `source`, since [`Block::separator`] can
    /// only hold whitespace that *follows* a block.
    pub fn parse(source: &str) -> Self {
        let lines = split_lines(source);
        let mut blocks: Vec<Block> = Vec::new();
        let mut index = 0;

        while index < lines.len() {
            let line = lines[index];
            if line.text.trim().is_empty() {
                index += 1;
                continue;
            }

            let (kind, last) = match classify(line.text) {
                LineKind::Fence { fence, info } => {
                    let mut close = index + 1;
                    let mut last = lines.len() - 1;
                    while close < lines.len() {
                        if is_fence_close(lines[close].text, &fence) {
                            last = close;
                            break;
                        }
                        close += 1;
                    }
                    (BlockKind::CodeBlock { fence, info }, last)
                }
                LineKind::Heading(level) => (BlockKind::Heading { level }, index),
                LineKind::ThematicBreak => (BlockKind::ThematicBreak, index),
                LineKind::Bullet(indent) => (BlockKind::BulletItem { indent }, index),
                LineKind::Ordered(indent, number) => {
                    (BlockKind::OrderedItem { indent, number }, index)
                }
                LineKind::Task(indent, checked) => (BlockKind::TaskItem { indent, checked }, index),
                LineKind::Quote => {
                    let mut last = index;
                    while last + 1 < lines.len() && is_quote_line(lines[last + 1].text) {
                        last += 1;
                    }
                    (BlockKind::Quote, last)
                }
                LineKind::Paragraph => {
                    let mut last = index;
                    while last + 1 < lines.len() {
                        let next = lines[last + 1].text;
                        if next.trim().is_empty() || !matches!(classify(next), LineKind::Paragraph)
                        {
                            break;
                        }
                        last += 1;
                    }
                    (BlockKind::Paragraph, last)
                }
            };

            let start = lines[index].start;
            let end = lines[last].start + lines[last].text.len();
            blocks.push(Block {
                kind,
                source: source[start..end].to_string(),
                start,
                end,
                separator: String::new(),
            });
            index = last + 1;
        }

        if blocks.is_empty() {
            // Empty or whitespace-only document: the trailing whitespace has
            // nothing to follow, so it becomes the placeholder's separator.
            blocks.push(Block {
                kind: BlockKind::Paragraph,
                source: String::new(),
                start: 0,
                end: 0,
                separator: source.to_string(),
            });
        } else {
            let bounds: Vec<(usize, usize)> = blocks.iter().map(|b| (b.start, b.end)).collect();
            for (position, block) in blocks.iter_mut().enumerate() {
                let gap_end = bounds
                    .get(position + 1)
                    .map(|(start, _)| *start)
                    .unwrap_or(source.len());
                block.separator = source[bounds[position].1..gap_end].to_string();
            }

            if let Some(first) = blocks.first_mut() {
                if first.start > 0 {
                    let end = first.end;
                    first.source = source[..end].to_string();
                    first.start = 0;
                }
            }
        }

        Self {
            source: source.to_string(),
            blocks,
        }
    }

    /// Rebuild the Markdown text, byte for byte.
    pub fn to_markdown(&self) -> String {
        let mut out = String::with_capacity(self.source.len());
        for block in &self.blocks {
            out.push_str(&block.source);
            out.push_str(&block.separator);
        }
        out
    }

    /// Block at `index`, or `None` when the index is out of bounds.
    pub fn block(&self, index: usize) -> Option<&Block> {
        self.blocks.get(index)
    }

    /// Replace the source of the block at `index`.
    ///
    /// Returns the byte range the block occupied *before* the edit (an empty
    /// range when `index` is out of bounds). Separators are preserved, so the
    /// surrounding blank lines do not move. The kind is re-derived when the new
    /// text parses as a single block, so replacing `"foo"` with `"## foo"`
    /// really turns the paragraph into a heading.
    pub fn replace_block(&mut self, index: usize, source: &str) -> Range<usize> {
        let Some(current) = self.blocks.get(index) else {
            return 0..0;
        };
        let range = current.start..current.end;
        let mut kind = current.kind.clone();
        let separator = current.separator.clone();

        let parsed = Document::parse(source);
        if let [only] = parsed.blocks.as_slice() {
            kind = only.kind.clone();
        }

        self.blocks[index] = Block {
            kind,
            source: source.to_string(),
            start: 0,
            end: 0,
            separator,
        };
        self.rebuild();
        range
    }

    /// Insert an empty block of `kind` after `index` and return its index.
    ///
    /// The empty block is "insertable": headings and list items are created
    /// with their marker (and a trailing space), code blocks are created with a
    /// matching closing fence. An out-of-bounds `index` appends at the end.
    pub fn insert_block_after(&mut self, index: usize, kind: BlockKind) -> usize {
        let anchor = index.min(self.blocks.len().saturating_sub(1));

        // A truly empty document holds a single placeholder paragraph: reuse it
        // instead of stacking an empty block on top of another one.
        if self.blocks.len() == 1
            && self.blocks[0].source.is_empty()
            && self.blocks[0].separator.is_empty()
        {
            self.blocks[0] = Block {
                kind: kind.clone(),
                source: empty_block_source(&kind),
                start: 0,
                end: 0,
                separator: String::new(),
            };
            self.rebuild();
            return 0;
        }

        let previous_is_list = is_list_item(&self.blocks[anchor].kind);
        let separator_between = if previous_is_list && is_list_item(&kind) {
            "\n"
        } else {
            "\n\n"
        };
        let carried = std::mem::take(&mut self.blocks[anchor].separator);

        let block = Block {
            kind: kind.clone(),
            source: empty_block_source(&kind),
            start: 0,
            end: 0,
            separator: carried,
        };
        self.blocks[anchor].separator = separator_between.to_string();
        self.blocks.insert(anchor + 1, block);
        self.rebuild();
        anchor + 1
    }

    /// Remove the block at `index` and return the index to reactivate.
    ///
    /// The removed block's separator is absorbed so no double blank line
    /// appears. When only one block is left it is emptied into an editable
    /// paragraph instead of disappearing.
    pub fn remove_block(&mut self, index: usize) -> usize {
        if self.blocks.len() <= 1 {
            let separator = self
                .blocks
                .first()
                .map(|block| block.separator.clone())
                .unwrap_or_default();
            self.blocks = vec![Block {
                kind: BlockKind::Paragraph,
                source: String::new(),
                start: 0,
                end: 0,
                separator,
            }];
            self.rebuild();
            return 0;
        }

        let index = index.min(self.blocks.len() - 1);
        let removed = self.blocks.remove(index);

        if index == 0 {
            // The next block simply becomes the first one; the separator that
            // followed the removed block stays where it is.
        } else if index >= self.blocks.len() {
            // Removed the last block: keep the text trailing whitespace.
            self.blocks[index - 1].separator = removed.separator;
        } else {
            let previous_is_list = is_list_item(&self.blocks[index - 1].kind);
            let next_is_list = is_list_item(&self.blocks[index].kind);
            self.blocks[index - 1].separator = if previous_is_list && next_is_list {
                "\n".to_string()
            } else {
                "\n\n".to_string()
            };
        }

        self.rebuild();
        index.min(self.blocks.len() - 1)
    }

    /// Recompute `source`, `start` and `end` from the blocks.
    fn rebuild(&mut self) {
        let mut out = String::with_capacity(self.source.len());
        let mut offset = 0;
        for block in &mut self.blocks {
            block.start = offset;
            offset += block.source.len();
            block.end = offset;
            out.push_str(&block.source);
            out.push_str(&block.separator);
            offset += block.separator.len();
        }
        self.source = out;
    }
}

/// Wrap `text` in `marker` unless it is empty or already carries it.
///
/// An existing occurrence of the marker is never doubled: wrapping
/// `"a **b** c"` with `"**"` would produce invalid emphasis, so the text is
/// returned unchanged.
pub fn wrap_inline(text: &str, marker: &str) -> String {
    if text.is_empty() || marker.is_empty() {
        return text.to_string();
    }
    if text.starts_with(marker) && text.ends_with(marker) && text.len() >= marker.len() * 2 {
        return text.to_string();
    }
    if text.contains(marker) {
        return text.to_string();
    }
    format!("{marker}{text}{marker}")
}

/// Add the marker when absent, remove it when `text` is already wrapped.
pub fn toggle_inline(text: &str, marker: &str) -> String {
    if text.is_empty() || marker.is_empty() {
        return text.to_string();
    }
    if let Some(inner) = text
        .strip_prefix(marker)
        .and_then(|rest| rest.strip_suffix(marker))
    {
        return inner.to_string();
    }
    wrap_inline(text, marker)
}

/// One source line: its text without the terminator, and its byte offset.
#[derive(Debug, Clone, Copy)]
struct Line<'a> {
    text: &'a str,
    start: usize,
}

/// Split on `\n`, keeping byte offsets; a trailing newline does not create an
/// extra empty line (it belongs to the previous block's separator). A `\r`
/// before `\n` stays out of `text` and therefore lands in the separator.
fn split_lines(source: &str) -> Vec<Line<'_>> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;

    for (position, byte) in bytes.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        let mut end = position;
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        lines.push(Line {
            text: &source[start..end],
            start,
        });
        start = position + 1;
    }

    if start < source.len() || lines.is_empty() {
        lines.push(Line {
            text: &source[start..],
            start,
        });
    }
    lines
}

/// Classification of a single line, before grouping.
#[derive(Debug)]
enum LineKind {
    Heading(u8),
    Fence { fence: String, info: String },
    Paragraph,
    Bullet(usize),
    Ordered(usize, u32),
    Task(usize, bool),
    Quote,
    ThematicBreak,
}

fn classify(line: &str) -> LineKind {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return LineKind::Paragraph;
    }
    if let Some((fence, info)) = fence_open(trimmed) {
        return LineKind::Fence { fence, info };
    }
    if let Some(level) = heading_level(trimmed) {
        return LineKind::Heading(level);
    }
    if is_thematic_break(trimmed) {
        return LineKind::ThematicBreak;
    }
    if is_quote_line(line) {
        return LineKind::Quote;
    }

    let (indent, rest) = split_indent(line);
    if let Some(checked) = task_marker(rest) {
        return LineKind::Task(indent, checked);
    }
    if is_bullet_marker(rest) {
        return LineKind::Bullet(indent);
    }
    if let Some(number) = ordered_number(rest) {
        return LineKind::Ordered(indent, number);
    }
    LineKind::Paragraph
}

/// `#` .. `######` followed by a space or the end of the line.
fn heading_level(trimmed: &str) -> Option<u8> {
    let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if rest.is_empty() || rest.starts_with(' ') {
        Some(hashes as u8)
    } else {
        None
    }
}

/// Opening fence: at least three backticks or tildes at the start of the line.
fn fence_open(trimmed: &str) -> Option<(String, String)> {
    let bytes = trimmed.as_bytes();
    let mark = *bytes.first()?;
    if mark != b'`' && mark != b'~' {
        return None;
    }
    let len = bytes.iter().take_while(|byte| **byte == mark).count();
    if len < 3 {
        return None;
    }
    Some((
        trimmed[..len].to_string(),
        trimmed[len..].trim().to_string(),
    ))
}

/// Closing fence: same character as the opener, at least as long, then blanks.
fn is_fence_close(line: &str, fence: &str) -> bool {
    let Some(mark) = fence.as_bytes().first().copied() else {
        return false;
    };
    let trimmed = line.trim_start();
    let run = trimmed.bytes().take_while(|byte| *byte == mark).count();
    run >= fence.len() && trimmed[run..].trim().is_empty()
}

fn is_quote_line(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

/// `---`, `***`, `___`: three or more of one character, spaces tolerated.
fn is_thematic_break(trimmed: &str) -> bool {
    let mut mark: Option<char> = None;
    let mut count = 0usize;
    for character in trimmed.chars() {
        match character {
            ' ' | '\t' => continue,
            '-' | '*' | '_' => match mark {
                Some(existing) if existing != character => return false,
                Some(_) => count += 1,
                None => {
                    mark = Some(character);
                    count += 1;
                }
            },
            _ => return false,
        }
    }
    count >= 3
}

/// Leading indentation width (tabs count for four columns) and the rest.
fn split_indent(line: &str) -> (usize, &str) {
    let mut width = 0;
    let mut offset = 0;
    for character in line.chars() {
        match character {
            ' ' => width += 1,
            '\t' => width += 4,
            _ => break,
        }
        offset += character.len_utf8();
    }
    (width, &line[offset..])
}

fn is_bullet_marker(rest: &str) -> bool {
    rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ")
}

/// `- [ ] `, `- [x] `, `* [X] `, `+ [ ]`.
fn task_marker(rest: &str) -> Option<bool> {
    let after = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))?;
    let mut characters = after.chars();
    if characters.next()? != '[' {
        return None;
    }
    let checked = match characters.next()? {
        ' ' => false,
        'x' | 'X' => true,
        _ => return None,
    };
    if characters.next()? != ']' {
        return None;
    }
    match characters.next() {
        None | Some(' ') => Some(checked),
        Some(_) => None,
    }
}

/// `12. ` prefix, with the parsed number.
fn ordered_number(rest: &str) -> Option<u32> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    rest[digits..].strip_prefix(". ")?;
    rest[..digits].parse().ok()
}

fn is_list_item(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::BulletItem { .. } | BlockKind::OrderedItem { .. } | BlockKind::TaskItem { .. }
    )
}

/// Source of a freshly inserted, empty block of `kind`.
///
/// A code block is inserted closed so it does not swallow the rest of the
/// document when it is re-parsed.
fn empty_block_source(kind: &BlockKind) -> String {
    match kind {
        BlockKind::CodeBlock { fence, info } => format!("{fence}{info}\n{fence}"),
        other => other.prefix(),
    }
}
