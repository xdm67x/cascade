//! Block-by-block Markdown editor with a rendered preview.
//!
//! GPUI Kit renders Markdown ([`TextView::markdown`]) but has no rich text
//! field, so bold cannot be shown while typing. This component takes the
//! honest alternative: **in-place editing per block**.
//!
//! * every block is rendered by `TextView`, without its Markdown markers;
//! * the block the user clicked is the only one replaced by a `Textarea`
//!   holding that block's Markdown source;
//! * leaving the block (Enter, blur, another click) commits its text back into
//!   the block model of [`cascade_core::markdown`].
//!
//! The result is a structural WYSIWYG: structure (headings, lists, quotes,
//! fenced code) is rendered, inline emphasis is not, and no dependency is
//! added.
//!
//! # Three modes
//!
//! [`EditorMode::Preview`] renders the whole document, [`EditorMode::Wysiwyg`]
//! is the per-block editor described above and [`EditorMode::Source`] edits the
//! raw Markdown in one field. All three read the same document model, so
//! switching modes never loses text.
//!
//! # Contracts this module keeps
//!
//! * **No stored language.** The caller passes the [`Language`] on every frame
//!   through [`markdown_editor`]; the component never caches it, so following a
//!   language change needs no synchronisation.
//! * **Byte offsets are not cursors.** [`Block::start`]/[`Block::end`] index the
//!   document source; caret and selection live in the input engine and are the
//!   only way to edit a selection ([`TextareaState::selected_text`] and
//!   [`TextareaState::replace`]).
//! * **Explicit element ids.** `TextView` keys its layout state by
//!   [`ElementId`], so every block gets its own id instead of the
//!   `CodeLocation` default.
//! * **Empty is a state, not a panic.** An empty document yields one empty
//!   paragraph block and the preview shows its empty state.
//!
//! # Repainting
//!
//! The component is rendered through [`MarkdownEditorView`], a stateless
//! `RenderOnce` element over an [`Entity<MarkdownEditor>`]: nothing observes
//! the entity, so `cx.notify()` alone would not schedule a frame. Every
//! mutating path therefore ends with `Window::refresh`, which is the only
//! repaint request this module makes.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Position, Textarea, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::Disableable as _;
use gpui_kit::*;

use cascade_core::i18n::{t, Language};
use cascade_core::markdown::{toggle_inline, Block, BlockKind, Document};
use cascade_core::theme as th;

use crate::widgets::*;

/// Translated label of `key`, without interpolation.
///
/// Every string of this component is static text, so the placeholder list is
/// always empty; this keeps the call sites readable.
fn tr(language: Language, key: &str) -> String {
    t(language, key, &[])
}

/// How the editor shows the document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditorMode {
    /// The whole document rendered, read only.
    Preview,
    /// One `Textarea` per active block, everything else rendered.
    Wysiwyg,
    /// The raw Markdown in a single field.
    Source,
}

impl EditorMode {
    /// The three modes, in toolbar order.
    pub fn all() -> [EditorMode; 3] {
        [EditorMode::Preview, EditorMode::Wysiwyg, EditorMode::Source]
    }

    /// i18n key of the toolbar label.
    pub fn label_key(self) -> &'static str {
        match self {
            EditorMode::Preview => "editor.mode_preview",
            EditorMode::Wysiwyg => "editor.mode_wysiwyg",
            EditorMode::Source => "editor.mode_source",
        }
    }

    /// Fragment used to build this mode's element id.
    fn slug(self) -> &'static str {
        match self {
            EditorMode::Preview => "preview",
            EditorMode::Wysiwyg => "wysiwyg",
            EditorMode::Source => "source",
        }
    }
}

/// A block of the document together with the field that edits it.
///
/// `state` only exists for the active block. It is created when the block is
/// activated, kept across a commit so the caret and the selection survive a
/// blur, and dropped when the block is left or the document is rebuilt: that is
/// what keeps a single caret in the whole editor.
struct BlockSlot {
    block: Block,
    state: Option<Entity<TextareaState>>,
    _subscription: Option<Subscription>,
}

impl BlockSlot {
    fn new(block: Block) -> Self {
        Self {
            block,
            state: None,
            _subscription: None,
        }
    }
}

/// A block-level or inline action of the toolbar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Bold,
    Italic,
    Code,
    Link,
    Heading,
    Bullet,
    Quote,
    CodeBlock,
}

impl Tool {
    /// Toolbar order: inline actions first, then block actions.
    const ALL: [Tool; 8] = [
        Tool::Bold,
        Tool::Italic,
        Tool::Code,
        Tool::Link,
        Tool::Heading,
        Tool::Bullet,
        Tool::Quote,
        Tool::CodeBlock,
    ];

    fn is_inline(self) -> bool {
        matches!(self, Tool::Bold | Tool::Italic | Tool::Code | Tool::Link)
    }

    fn key(self) -> &'static str {
        match self {
            Tool::Bold => "bold",
            Tool::Italic => "italic",
            Tool::Code => "code",
            Tool::Link => "link",
            Tool::Heading => "heading",
            Tool::Bullet => "list",
            Tool::Quote => "quote",
            Tool::CodeBlock => "code_block",
        }
    }

    fn tooltip_key(self) -> &'static str {
        match self {
            Tool::Bold => "editor.toolbar_bold",
            Tool::Italic => "editor.toolbar_italic",
            Tool::Code => "editor.toolbar_code",
            Tool::Link => "editor.toolbar_link",
            Tool::Heading => "editor.toolbar_heading",
            Tool::Bullet => "editor.toolbar_list",
            Tool::Quote => "editor.toolbar_quote",
            Tool::CodeBlock => "editor.toolbar_code_block",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Tool::Bold => IconName::Bold,
            Tool::Italic => IconName::Italic,
            Tool::Code => IconName::Code,
            Tool::Link => IconName::Link,
            Tool::Heading => IconName::Heading,
            Tool::Bullet => IconName::List,
            Tool::Quote => IconName::Quote,
            Tool::CodeBlock => IconName::SquareCode,
        }
    }
}

/// The editor state. Render it with [`markdown_editor`].
pub struct MarkdownEditor {
    mode: EditorMode,
    document: Document,
    slots: Vec<BlockSlot>,
    active: Option<usize>,
    /// Last value known to be saved; dirty is `source(cx) != baseline`.
    baseline: String,
    scroll: ScrollHandle,
    /// Buffer of the raw Markdown shown in [`EditorMode::Source`].
    source_state: Entity<TextareaState>,
    /// Focus target of the editor itself, tracked by its root element.
    ///
    /// Leaving a block with Escape hands the focus here rather than letting it
    /// fall to the window: the keyboard stays inside the editor, and the field
    /// being dropped never emits a second, stray blur.
    focus_handle: FocusHandle,
}

impl MarkdownEditor {
    /// Build an editor over `source`, starting in the block editor.
    pub fn new(
        source: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source: SharedString = source.into();
        let document = Document::parse(source.as_ref());
        let slots = slots_of(&document);
        let text = source.clone();
        let source_state = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
        Self {
            mode: EditorMode::Wysiwyg,
            document,
            slots,
            active: None,
            baseline: source.to_string(),
            scroll: ScrollHandle::new(),
            source_state,
            focus_handle: cx.focus_handle(),
        }
    }

    /// Current Markdown text, including the active block's uncommitted keys.
    ///
    /// This is the snapshot a caller saves: it never re-parses, it only
    /// concatenates `source + separator` per slot, exactly like
    /// [`Document::to_markdown`]. Source mode is the exception by design: its
    /// raw buffer is the text until the mode is left, so it is returned as is.
    pub fn source(&self, cx: &App) -> String {
        if self.mode == EditorMode::Source {
            return self.source_state.read(cx).value().to_string();
        }
        let mut out = String::with_capacity(self.document.source.len());
        for slot in &self.slots {
            match &slot.state {
                // The active field is the live text: what the user typed is
                // what the caller saves, whitespace included, before any
                // commit. A block never owns a newline it did not receive from
                // the keyboard, so nothing is trimmed here.
                Some(state) => out.push_str(state.read(cx).value().as_ref()),
                None => out.push_str(&slot.block.source),
            }
            out.push_str(&slot.block.separator);
        }
        out
    }

    /// Replace the whole document.
    ///
    /// Setting the text the editor already holds is a no-op on purpose: the
    /// caller can push its saved value back after a save without stealing the
    /// focus or resetting the mode.
    pub fn set_source(&mut self, source: &str, window: &mut Window, cx: &mut Context<Self>) {
        if source == self.source(cx) {
            return;
        }
        self.document = Document::parse(source);
        self.slots = slots_of(&self.document);
        self.active = None;
        self.source_state
            .update(cx, |state, cx| state.set_value(source, window, cx));
        window.refresh();
    }

    #[allow(dead_code)] // accesseur public, non consommé par le drawer
    pub fn mode(&self) -> EditorMode {
        self.mode
    }

    /// Switch mode, committing whatever is being edited first.
    ///
    /// `Preview` and `Source` commit the active block; leaving `Wysiwyg` drops
    /// its field with its focus.
    pub fn set_mode(&mut self, mode: EditorMode, window: &mut Window, cx: &mut Context<Self>) {
        if mode == self.mode {
            return;
        }
        match self.mode {
            // The raw buffer is authoritative in Source mode.
            EditorMode::Source => self.write_back_source_buffer(window, cx),
            EditorMode::Wysiwyg => {
                self.commit_active(window, cx);
            }
            EditorMode::Preview => {}
        }
        if mode != EditorMode::Wysiwyg {
            self.drop_states();
            self.active = None;
        }
        self.mode = mode;
        if mode == EditorMode::Source {
            let text = self.document.to_markdown();
            self.source_state
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
        cx.notify();
        window.refresh();
    }

    /// Whether the text differs from the last saved value.
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.source(cx) != self.baseline
    }

    /// Record `saved` as the value the document matches.
    pub fn mark_saved(&mut self, saved: &str, cx: &mut Context<Self>) {
        self.baseline = saved.to_string();
        cx.notify();
    }

    /// Open block `index` for editing and focus its field.
    ///
    /// Committing the block being edited first is what makes "click another
    /// block" a single, lossless action.
    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.slots.len() {
            return;
        }
        let previous = self.active;
        if previous == Some(index) {
            match self.slots.get(index).and_then(|slot| slot.state.clone()) {
                Some(state) => state.update(cx, |state, cx| state.focus(window, cx)),
                None => self.open_state(index, window, cx),
            }
            window.refresh();
            return;
        }

        if previous.is_some() {
            self.commit_active(window, cx);
        }
        if let Some(previous) = previous {
            if let Some(slot) = self.slots.get_mut(previous) {
                slot.state = None;
                slot._subscription = None;
            }
        }
        self.open_state(index, window, cx);
        self.active = Some(index);
        cx.notify();
        window.refresh();
    }

    /// Leave the block being edited (Escape): commit it and show it rendered.
    ///
    /// Unlike Enter, no block is created. The text is kept as typed, like a
    /// blur, except for a trailing newline that [`normalize_block_source`]
    /// drops. The focus goes back to the editor's container before the field is
    /// dropped, so no stray blur commits a second time.
    fn exit_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !escape_outcome(self.mode, self.active) {
            return;
        }
        let Some(index) = self.active else {
            return;
        };
        if let Some(state) = self.slots.get(index).and_then(|slot| slot.state.clone()) {
            let raw = state.read(cx).value().to_string();
            let trimmed = normalize_block_source(&raw);
            if trimmed != raw {
                state.update(cx, |state, cx| state.set_value(trimmed, window, cx));
            }
        }
        self.commit_active(window, cx);
        window.focus(&self.focus_handle, cx);
        if let Some(slot) = self.slots.get_mut(index) {
            slot.state = None;
            slot._subscription = None;
        }
        self.active = None;
        cx.notify();
        window.refresh();
    }

    // ------------------------------------------------------------------ //
    // Document plumbing
    // ------------------------------------------------------------------ //

    /// Rebuild the slots from the document, dropping every editing field.
    fn reload_slots(&mut self) {
        self.slots = slots_of(&self.document);
    }

    fn drop_states(&mut self) {
        for slot in &mut self.slots {
            slot.state = None;
            slot._subscription = None;
        }
    }

    /// Publish `document.to_markdown()` into the raw Markdown buffer.
    fn refresh_source_buffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.document.to_markdown();
        self.source_state
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Re-parse the raw Markdown buffer when Source mode was the last one.
    fn write_back_source_buffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.source_state.read(cx).value().to_string();
        if text == self.document.to_markdown() {
            return;
        }
        self.document = Document::parse(&text);
        self.reload_slots();
        self.active = None;
        window.refresh();
    }

    /// Create the field for `index`, install it, subscribe to its events and
    /// focus it.
    fn open_state(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(block) = self.slots.get(index).map(|slot| slot.block.clone()) else {
            return;
        };
        let source = block.source.clone();
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 14)
                // A plain Enter ends the block instead of adding a line;
                // Shift+Enter keeps the default newline.
                .submit_on_enter(true)
                .default_value(source)
        });
        let subscription = cx.subscribe_in(
            &state,
            window,
            move |this, _state, event: &InputEvent, window, cx| {
                this.on_input(index, event, window, cx);
            },
        );
        if let Some(slot) = self.slots.get_mut(index) {
            slot.state = Some(state.clone());
            slot._subscription = Some(subscription);
        }
        match caret_after_marker(&block) {
            // A block created from scratch holds only its marker: the caret
            // belongs after it, where the user starts writing.
            Some(character) => state.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(0, character), window, cx)
            }),
            None => state.update(cx, |state, cx| state.focus(window, cx)),
        }
        window.refresh();
    }

    /// Push the active block's text into the model.
    ///
    /// Returns whether the document changed. The block stays active and keeps
    /// its field, and with it its selection: a blur caused by clicking a
    /// toolbar button must not throw the selection away, otherwise "Bold" would
    /// have nothing left to wrap. The slot is rebuilt around that same field so
    /// the re-derived kind (a paragraph that just became a heading) shows up in
    /// the badge.
    fn commit_active(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.active else {
            return false;
        };
        let (current, raw) = {
            let Some(slot) = self.slots.get(index) else {
                return false;
            };
            let Some(state) = slot.state.as_ref() else {
                return false;
            };
            (
                slot.block.source.clone(),
                state.read(cx).value().to_string(),
            )
        };
        if raw == current {
            return false;
        }

        self.document.replace_block(index, &raw);
        let carried = self
            .slots
            .get_mut(index)
            .map(|slot| (slot.state.take(), slot._subscription.take()));
        self.reload_slots();
        if let (Some(slot), Some((carried_state, carried_subscription))) =
            (self.slots.get_mut(index), carried)
        {
            slot.state = carried_state;
            slot._subscription = carried_subscription;
        }
        self.refresh_source_buffer(window, cx);
        cx.notify();
        window.refresh();
        true
    }

    fn on_input(
        &mut self,
        index: usize,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // Every keystroke is a new frame: the toolbar shows the dirty
            // state and the source snapshot follows the field.
            InputEvent::Change => {
                cx.notify();
                window.refresh();
            }
            InputEvent::PressEnter { shift: false, .. } => self.split_block(index, window, cx),
            InputEvent::PressEnter { shift: true, .. } => {}
            InputEvent::Focus => {}
            // Focus left the field without an explicit commit.
            InputEvent::Blur => {
                self.commit_active(window, cx);
            }
        }
    }

    /// End the block with Enter: commit it and open the next one.
    fn split_block(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != EditorMode::Wysiwyg || self.active != Some(index) {
            return;
        }
        // Enter ends the block instead of adding a line. `submit_on_enter`
        // already suppresses the newline today; if an engine ever inserts it
        // before this event, drop it here so no phantom empty line survives.
        // Blur commits do not go through this path and keep the user's text.
        if let Some(state) = self.slots.get(index).and_then(|slot| slot.state.clone()) {
            let raw = state.read(cx).value().to_string();
            let trimmed = normalize_block_source(&raw);
            if trimmed != raw {
                state.update(cx, |state, cx| state.set_value(trimmed, window, cx));
            }
        }
        self.commit_active(window, cx);
        let kind = self
            .slots
            .get(index)
            .map(|slot| slot.block.kind.continuation())
            .unwrap_or(BlockKind::Paragraph);
        let next = self.document.insert_block_after(index, kind);
        self.reload_slots();
        self.active = None;
        self.activate(next, window, cx);
        self.refresh_source_buffer(window, cx);
    }

    /// Append an empty paragraph after the last block and edit it.
    ///
    /// Wysiwyg only: in Source mode the raw buffer is authoritative, and
    /// inserting into the model would be lost when the buffer is parsed back.
    fn add_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != EditorMode::Wysiwyg {
            return;
        }
        self.commit_active(window, cx);
        let last = self.slots.len().saturating_sub(1);
        let index = self.document.insert_block_after(last, BlockKind::Paragraph);
        self.reload_slots();
        self.active = None;
        self.activate(index, window, cx);
        self.refresh_source_buffer(window, cx);
        cx.notify();
        window.refresh();
    }

    /// Delete a block; the model decides which index to open next, and the
    /// last block is emptied instead of removed.
    fn remove_block(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != EditorMode::Wysiwyg || index >= self.slots.len() {
            return;
        }
        // A delete is not a commit: the block leaves with its uncommitted text.
        let next = self.document.remove_block(index);
        self.reload_slots();
        self.active = None;
        self.activate(next, window, cx);
        self.refresh_source_buffer(window, cx);
        cx.notify();
    }

    fn run_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == EditorMode::Preview {
            return;
        }
        if tool.is_inline() {
            self.wrap_selection(tool, window, cx);
        } else {
            self.retarget_active(tool, window, cx);
        }
    }

    /// Wrap the selection of the active field with an inline marker.
    ///
    /// The edit goes through the input engine, never through byte offsets.
    fn wrap_selection(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.active else {
            return;
        };
        let Some(state) = self.slots.get(index).and_then(|slot| slot.state.clone()) else {
            return;
        };
        let selected = state.read(cx).selected_text().to_string();
        if selected.is_empty() {
            return;
        }
        let replacement = match tool {
            Tool::Bold => toggle_inline(&selected, "**"),
            Tool::Italic => toggle_inline(&selected, "*"),
            Tool::Code => toggle_inline(&selected, "`"),
            Tool::Link => format!("[{selected}](https://)"),
            Tool::Heading | Tool::Bullet | Tool::Quote | Tool::CodeBlock => return,
        };
        state.update(cx, |state, cx| {
            state.replace(replacement, window, cx);
            // Clicking a toolbar button moved the focus away; give it back so
            // the next keystroke lands in the block being formatted.
            state.focus(window, cx);
        });
        cx.notify();
        window.refresh();
    }

    /// Re-target the active block on another structure (`## `, `- `, `> `,
    /// fenced code).
    fn retarget_active(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.active else {
            return;
        };
        // Transform what the user sees, including uncommitted keys.
        self.commit_active(window, cx);
        let Some(block) = self.slots.get(index).map(|slot| slot.block.clone()) else {
            return;
        };
        let Some(source) = retarget(&block, tool) else {
            return;
        };
        if source == block.source {
            return;
        }
        self.document.replace_block(index, &source);
        self.reload_slots();
        self.active = None;
        if self.mode == EditorMode::Wysiwyg {
            self.activate(index, window, cx);
        }
        self.refresh_source_buffer(window, cx);
        cx.notify();
    }

    /// The selected text of the active block, if any.
    fn selection(&self, cx: &App) -> Option<String> {
        let index = self.active?;
        let state = self.slots.get(index)?.state.as_ref()?;
        let selected = state.read(cx).selected_text().to_string();
        if selected.is_empty() {
            None
        } else {
            Some(selected)
        }
    }

    /// True when the document holds nothing but whitespace.
    fn is_empty(&self) -> bool {
        self.document.source.trim().is_empty()
    }
}

/// A frame of [`MarkdownEditor`] bound to one language.
///
/// The language lives here, not in the editor: a new frame simply receives the
/// new one.
#[derive(IntoElement)]
pub struct MarkdownEditorView {
    editor: Entity<MarkdownEditor>,
    language: Language,
}

impl RenderOnce for MarkdownEditorView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let editor = self.editor;
        let language = self.language;
        let state = editor.read(cx);
        div()
            .id("markdown-editor")
            .track_focus(&state.focus_handle)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w_full()
            .child(toolbar(&editor, state, language, cx))
            .child(surface(&editor, state, language, cx))
    }
}

/// Render `editor` for one frame in `language`.
pub fn markdown_editor(editor: &Entity<MarkdownEditor>, language: Language) -> MarkdownEditorView {
    MarkdownEditorView {
        editor: editor.clone(),
        language,
    }
}

// ------------------------------------------------------------------------- //
// Rendering
// ------------------------------------------------------------------------- //

fn toolbar(
    editor: &Entity<MarkdownEditor>,
    state: &MarkdownEditor,
    language: Language,
    cx: &App,
) -> AnyElement {
    let mut modes = div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(th::RADIUS_SM))
        .bg(rgb(th::SURFACE));
    for mode in EditorMode::all() {
        modes = modes.child(mode_button(editor, state.mode, mode, language, cx));
    }

    let mut bar = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .child(modes);

    if state.mode != EditorMode::Preview {
        let mut inline = div().flex().items_center().gap(px(1.0));
        let mut block = div().flex().items_center().gap(px(1.0));
        for tool in Tool::ALL {
            let button = tool_button(editor, state, tool, language, cx);
            if tool.is_inline() {
                inline = inline.child(button);
            } else {
                block = block.child(button);
            }
        }
        bar = bar.child(inline).child(v_divider(16.0)).child(block);
    }

    bar.child(div().flex_1())
        .child(save_status(state, language, cx))
        .into_any_element()
}

fn mode_button(
    editor: &Entity<MarkdownEditor>,
    current: EditorMode,
    mode: EditorMode,
    language: Language,
    cx: &App,
) -> Button {
    let active = mode == current;
    let (background, foreground) = if active {
        (th::SURFACE_3, th::TEXT)
    } else {
        (th::SURFACE, th::MUTED)
    };
    let style = ButtonCustomVariant::new(cx)
        .color(rgb(background).into())
        .foreground(rgb(foreground).into())
        .hover(rgb(th::SURFACE_3).into())
        .active(rgb(th::SURFACE_3).into());
    let editor = editor.clone();
    Button::new(ElementId::Name(format!("spec-mode-{}", mode.slug()).into()))
        .custom(style)
        .label(tr(language, mode.label_key()))
        .compact()
        .on_click(move |_, window, cx| {
            editor.update(cx, |this, cx| this.set_mode(mode, window, cx));
        })
}

fn tool_button(
    editor: &Entity<MarkdownEditor>,
    state: &MarkdownEditor,
    tool: Tool,
    language: Language,
    cx: &App,
) -> Button {
    let enabled = if tool.is_inline() {
        state.selection(cx).is_some()
    } else {
        state.active.is_some()
    };
    let color = if enabled { th::MUTED } else { th::FAINT };
    let editor = editor.clone();
    icon_button(
        ElementId::Name(format!("spec-tool-{}", tool.key()).into()),
        tool.icon(),
        color,
        cx,
    )
    .tooltip(tr(language, tool.tooltip_key()))
    .disabled(!enabled)
    .on_click(move |_, window, cx| {
        editor.update(cx, |this, cx| this.run_tool(tool, window, cx));
    })
}

fn save_status(state: &MarkdownEditor, language: Language, cx: &App) -> AnyElement {
    if state.is_dirty(cx) {
        body(tr(language, "editor.dirty"), 10.6, th::WARNING_TEXT).into_any_element()
    } else {
        body(tr(language, "editor.saved"), 10.6, th::FAINT).into_any_element()
    }
}

fn surface(
    editor: &Entity<MarkdownEditor>,
    state: &MarkdownEditor,
    language: Language,
    cx: &App,
) -> AnyElement {
    let content = match state.mode {
        EditorMode::Preview => preview(editor, state, language, cx),
        EditorMode::Wysiwyg => blocks(editor, state, language, cx),
        EditorMode::Source => source(state, language),
    };
    div()
        .id("markdown-editor-surface")
        .w_full()
        .h(px(360.0))
        .rounded(px(th::RADIUS_MD))
        .bg(rgb(th::SURFACE))
        .border_1()
        .border_color(rgb(th::BORDER))
        .overflow_y_scroll()
        .track_scroll(&state.scroll)
        .child(content)
        .into_any_element()
}

fn preview(
    editor: &Entity<MarkdownEditor>,
    state: &MarkdownEditor,
    language: Language,
    cx: &App,
) -> AnyElement {
    if state.is_empty() {
        let editor = editor.clone();
        return div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .h_full()
            .p(px(24.0))
            .child(body(tr(language, "editor.preview_empty"), 12.0, th::FAINT))
            .child(
                ghost_button(
                    "spec-start-writing",
                    tr(language, "editor.start_writing"),
                    Some(IconName::PenLine),
                    cx,
                )
                .on_click(move |_, window, cx| {
                    editor.update(cx, |this, cx| {
                        this.set_mode(EditorMode::Wysiwyg, window, cx);
                        this.activate(0, window, cx);
                    });
                }),
            )
            .into_any_element();
    }

    div()
        .p(px(14.0))
        .child(
            TextView::markdown(
                ElementId::Name("spec-preview".into()),
                state.document.source.clone(),
            )
            .selectable(true)
            .scrollable(false),
        )
        .into_any_element()
}

fn blocks(
    editor: &Entity<MarkdownEditor>,
    state: &MarkdownEditor,
    language: Language,
    cx: &App,
) -> AnyElement {
    let mut list = div().flex().flex_col().gap(px(6.0));
    for (index, slot) in state.slots.iter().enumerate() {
        list = list.child(if state.active == Some(index) && slot.state.is_some() {
            active_block(editor, slot, index, language, cx)
        } else {
            quiet_block(editor, slot, index, language)
        });
    }

    let editor_add = editor.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(10.0))
        .child(list)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    ghost_button(
                        "spec-add-block",
                        tr(language, "editor.add_block"),
                        Some(IconName::Plus),
                        cx,
                    )
                    .compact()
                    .on_click(move |_, window, cx| {
                        editor_add.update(cx, |this, cx| this.add_block(window, cx));
                    }),
                )
                .child(div().flex_1())
                .child(body(tr(language, "editor.edit_hint"), 10.4, th::FAINT)),
        )
        .into_any_element()
}

/// A block nobody is editing: rendered, clickable, separators shown as space.
fn quiet_block(
    editor: &Entity<MarkdownEditor>,
    slot: &BlockSlot,
    index: usize,
    language: Language,
) -> AnyElement {
    let content: AnyElement = if slot.block.source.trim().is_empty() {
        body(tr(language, "editor.block_placeholder"), 12.0, th::FAINT).into_any_element()
    } else {
        TextView::markdown(
            ElementId::Name(format!("spec-block-md-{index}").into()),
            slot.block.source.clone(),
        )
        .selectable(false)
        .scrollable(false)
        .into_any_element()
    };
    let editor = editor.clone();
    div()
        .id(ElementId::Name(format!("spec-block-{index}").into()))
        .px(px(6.0))
        .py(px(4.0))
        .rounded(px(th::RADIUS_SM))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(th::SURFACE_2)))
        .on_click(move |_, window, cx| {
            editor.update(cx, |this, cx| this.activate(index, window, cx));
        })
        .child(content)
        .into_any_element()
}

/// The one block being edited.
fn active_block(
    editor: &Entity<MarkdownEditor>,
    slot: &BlockSlot,
    index: usize,
    language: Language,
    cx: &App,
) -> AnyElement {
    let Some(text_state) = slot.state.clone() else {
        return quiet_block(editor, slot, index, language);
    };
    let code = slot.block.kind.is_code();

    let trash = editor.clone();
    let head = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(block_badge(&slot.block.kind))
        .child(div().flex_1())
        .child(
            icon_button(
                ElementId::Name(format!("spec-block-trash-{index}").into()),
                IconName::Trash,
                th::FAINT,
                cx,
            )
            .tooltip(tr(language, "editor.remove_block"))
            .on_click(move |_, window, cx| {
                trash.update(cx, |this, cx| this.remove_block(index, window, cx));
            }),
        );

    let empty = text_state.read(cx).value().is_empty();
    let mut field = div().relative().w_full().child(
        Textarea::new(&text_state)
            .w_full()
            .bordered(false)
            .appearance(false)
            .font_family(if code { th::FONT_MONO } else { th::FONT_UI }),
    );
    if empty {
        field = field.child(
            div()
                .absolute()
                .top(px(4.0))
                .left(px(6.0))
                .text_size(px(12.5))
                .text_color(rgb(th::FAINT))
                .child(tr(language, "editor.block_placeholder")),
        );
    }

    // Escape leaves the block. Key bindings run before key listeners, so the
    // field's own Escape action (closing a menu, collapsing extra cursors) is
    // served first; only an Escape it lets through reaches this listener.
    let escape = editor.clone();
    let field = div()
        .w_full()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let keystroke = &event.keystroke;
            if keystroke.key != "escape" || keystroke.modifiers.modified() {
                return;
            }
            let (mode, active) = {
                let editor = escape.read(cx);
                (editor.mode, editor.active)
            };
            if !escape_outcome(mode, active) {
                return;
            }
            escape.update(cx, |editor, cx| editor.exit_active(window, cx));
            // Consumed: the drawer and any parent modal never see it.
            cx.stop_propagation();
        })
        .child(field);

    let mut card = div()
        .id(ElementId::Name(format!("spec-block-edit-{index}").into()))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .rounded(px(th::RADIUS_SM))
        .bg(rgb(th::SURFACE_2))
        .border_1()
        .border_color(rgb(th::ACCENT))
        .p(px(8.0))
        .child(head)
        .child(field);
    if code {
        card = card.font_family(th::FONT_MONO);
    }
    card.into_any_element()
}

fn source(state: &MarkdownEditor, language: Language) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .h_full()
        .p(px(12.0))
        .child(
            div().flex_1().min_h(px(280.0)).child(
                Textarea::new(&state.source_state)
                    .h_full()
                    .w_full()
                    .font_family(th::FONT_MONO),
            ),
        )
        .child(body(tr(language, "editor.source_hint"), 10.4, th::FAINT))
        .into_any_element()
}

/// Type badge of a block (`H2`, `P`, `•`, `1.`, `>`, the code fence, …).
fn block_badge(kind: &BlockKind) -> AnyElement {
    let (label, color) = match kind {
        BlockKind::Heading { level } => (format!("H{}", (*level).clamp(1, 6)), th::ACCENT_SOFT),
        BlockKind::Paragraph => ("P".to_string(), th::MUTED),
        BlockKind::BulletItem { .. } => ("•".to_string(), th::MUTED),
        BlockKind::OrderedItem { number, .. } => (format!("{number}."), th::MUTED),
        BlockKind::TaskItem { checked, .. } => {
            (if *checked { "[x]" } else { "[ ]" }.to_string(), th::MUTED)
        }
        BlockKind::Quote => (">".to_string(), th::MUTED),
        BlockKind::CodeBlock { fence, .. } => (fence.clone(), th::ACCENT_SOFT),
        BlockKind::ThematicBreak => ("—".to_string(), th::MUTED),
    };
    chip(label, color, th::SURFACE_3).into_any_element()
}

// ------------------------------------------------------------------------- //
// Block text helpers
// ------------------------------------------------------------------------- //

/// Whether Escape must be consumed to leave the block being edited.
///
/// Only the block editor has blocks to leave, and only while one is open: a
/// second Escape, or any Escape in Preview and Source, keeps its default route.
fn escape_outcome(mode: EditorMode, active: Option<usize>) -> bool {
    mode == EditorMode::Wysiwyg && active.is_some()
}

fn slots_of(document: &Document) -> Vec<BlockSlot> {
    document
        .blocks
        .iter()
        .cloned()
        .map(BlockSlot::new)
        .collect()
}

/// Drop the newline `PressEnter` may leave at the end of a block.
///
/// `gpui-base` 0.10 with `submit_on_enter(true)` emits
/// [`InputEvent::PressEnter`] *without* inserting the newline (only
/// `Shift+Enter` inserts one), so in practice this only guards against an
/// engine that would insert it first. The block separator already owns the
/// whitespace after a block: keeping the newline inside the block would leave
/// a phantom empty line on commit.
fn normalize_block_source(value: &str) -> String {
    match value.strip_suffix('\n') {
        Some(rest) => rest.to_string(),
        None => value.to_string(),
    }
}

/// Where to put the caret in a freshly inserted block: after its marker.
///
/// Returns the UTF-16 column of the caret on the first line, or `None` when the
/// block holds real text and the caret belongs at the start.
fn caret_after_marker(block: &Block) -> Option<u32> {
    let prefix = block.kind.prefix();
    if prefix.is_empty() || block.source != prefix {
        return None;
    }
    Some(prefix.chars().count() as u32)
}

/// Source of `block` re-targeted on `tool`, or `None` when it cannot be.
fn retarget(block: &Block, tool: Tool) -> Option<String> {
    let body = block_body(block);
    Some(match tool {
        Tool::Heading => format!("## {body}"),
        Tool::Bullet => format!("- {body}"),
        Tool::Quote => quote_lines(&body),
        Tool::CodeBlock => {
            if block.kind.is_code() {
                return None;
            }
            format!("```\n{body}\n```")
        }
        Tool::Bold | Tool::Italic | Tool::Code | Tool::Link => return None,
    })
}

/// Prefix every line of `body` with a quote marker.
fn quote_lines(body: &str) -> String {
    if body.is_empty() {
        return "> ".to_string();
    }
    body.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Text of a block without the marker that opens it.
///
/// A block action retargets a block (`## Title` → `- Title`), so the old marker
/// has to leave before the new one arrives.
fn block_body(block: &Block) -> String {
    let source = block.source.as_str();
    match &block.kind {
        BlockKind::Heading { level } => {
            let hashes = "#".repeat(usize::from((*level).clamp(1, 6)));
            source
                .strip_prefix(&hashes)
                .unwrap_or(source)
                .trim_start()
                .to_string()
        }
        BlockKind::BulletItem { .. } => strip_list_marker(source),
        BlockKind::OrderedItem { .. } => strip_ordered_marker(source),
        BlockKind::TaskItem { .. } => strip_task_marker(source),
        BlockKind::Quote => source
            .lines()
            .map(|line| {
                line.trim_start()
                    .strip_prefix('>')
                    .unwrap_or(line)
                    .trim_start()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        BlockKind::Paragraph | BlockKind::CodeBlock { .. } | BlockKind::ThematicBreak => {
            source.to_string()
        }
    }
}

fn strip_list_marker(source: &str) -> String {
    let trimmed = source.trim_start();
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            return rest.to_string();
        }
    }
    trimmed.to_string()
}

fn strip_ordered_marker(source: &str) -> String {
    let trimmed = source.trim_start();
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    match trimmed[digits..].strip_prefix(". ") {
        Some(rest) => rest.to_string(),
        None => trimmed.to_string(),
    }
}

fn strip_task_marker(source: &str) -> String {
    let trimmed = source.trim_start();
    let after = ["- ", "* ", "+ "]
        .iter()
        .find_map(|marker| trimmed.strip_prefix(marker))
        .unwrap_or(trimmed);
    for marker in ["[ ] ", "[x] ", "[X] "] {
        if let Some(rest) = after.strip_prefix(marker) {
            return rest.to_string();
        }
    }
    after.to_string()
}

#[cfg(test)]
mod tests {
    // `use super::*` would pull GPUI's `test` attribute macro into scope and
    // shadow the standard one, so the helpers used here are named explicitly.
    use super::{
        block_body, caret_after_marker, escape_outcome, normalize_block_source, retarget,
        EditorMode, MarkdownEditor, MarkdownEditorView, Tool,
    };
    use cascade_core::markdown::{BlockKind, Document};
    use gpui_kit::IntoElement;

    #[test]
    fn all_yields_the_three_modes() {
        let modes = EditorMode::all();
        assert_eq!(modes.len(), 3);
        for mode in [EditorMode::Preview, EditorMode::Wysiwyg, EditorMode::Source] {
            assert!(modes.contains(&mode), "missing mode in EditorMode::all");
        }
    }

    #[test]
    fn label_keys_are_unique_and_namespaced() {
        let mut seen = std::collections::BTreeSet::new();
        for mode in EditorMode::all() {
            let key = mode.label_key();
            assert!(
                key.starts_with("editor.mode_"),
                "{key} must be namespaced under editor.mode_"
            );
            assert!(seen.insert(key), "duplicate label key {key}");
        }
        assert_eq!(seen.len(), EditorMode::all().len());
    }

    #[test]
    fn all_is_stable() {
        assert!(EditorMode::all() == EditorMode::all());
        assert!(EditorMode::all()[0] == EditorMode::Preview);
        assert!(EditorMode::all()[2] == EditorMode::Source);
    }

    #[test]
    fn view_is_an_element() {
        // The integration ticket passes `markdown_editor(..)` to `.child`;
        // this fails to compile if the view stops being an element.
        fn require_into_element<E: IntoElement>() {}
        require_into_element::<MarkdownEditorView>();
    }

    #[test]
    fn public_api_matches_the_contract() {
        use gpui_kit::{App, Context, Entity, RenderOnce, Window};

        fn assert_mode_traits<T: Clone + Copy + PartialEq + Eq>() {}
        assert_mode_traits::<EditorMode>();

        fn assert_render_once<R: RenderOnce>() {}
        assert_render_once::<MarkdownEditorView>();

        // Every signature of the contract the integration ticket relies on.
        // `new` takes `impl Into<SharedString>`: this wrapper pins that it
        // accepts both an owned `String` and a borrowed `&str`.
        fn new_with_source<S: Into<gpui_kit::SharedString>>(
            source: S,
            window: &mut Window,
            cx: &mut Context<MarkdownEditor>,
        ) -> MarkdownEditor {
            MarkdownEditor::new(source, window, cx)
        }
        let _new_owned: fn(String, &mut Window, &mut Context<MarkdownEditor>) -> MarkdownEditor =
            new_with_source::<String>;
        let _new_borrowed: fn(
            &'static str,
            &mut Window,
            &mut Context<MarkdownEditor>,
        ) -> MarkdownEditor = new_with_source::<&'static str>;
        let _source: fn(&MarkdownEditor, &App) -> String = MarkdownEditor::source;
        let _set_source: fn(&mut MarkdownEditor, &str, &mut Window, &mut Context<MarkdownEditor>) =
            MarkdownEditor::set_source;
        let _mode: fn(&MarkdownEditor) -> EditorMode = MarkdownEditor::mode;
        let _set_mode: fn(
            &mut MarkdownEditor,
            EditorMode,
            &mut Window,
            &mut Context<MarkdownEditor>,
        ) = MarkdownEditor::set_mode;
        let _is_dirty: fn(&MarkdownEditor, &App) -> bool = MarkdownEditor::is_dirty;
        let _mark_saved: fn(&mut MarkdownEditor, &str, &mut Context<MarkdownEditor>) =
            MarkdownEditor::mark_saved;
        let _activate: fn(&mut MarkdownEditor, usize, &mut Window, &mut Context<MarkdownEditor>) =
            MarkdownEditor::activate;
        let _all: fn() -> [EditorMode; 3] = EditorMode::all;
        let _label_key: fn(EditorMode) -> &'static str = EditorMode::label_key;
        let _view: fn(&Entity<MarkdownEditor>, cascade_core::i18n::Language) -> MarkdownEditorView =
            super::markdown_editor;
    }

    #[test]
    fn block_body_strips_the_current_marker() {
        let heading = Document::parse("## Title");
        assert_eq!(block_body(&heading.blocks[0]), "Title");

        let bullet = Document::parse("- one");
        assert_eq!(block_body(&bullet.blocks[0]), "one");

        let ordered = Document::parse("12. twelve");
        assert_eq!(block_body(&ordered.blocks[0]), "twelve");

        let quote = Document::parse("> a\n> b");
        assert_eq!(block_body(&quote.blocks[0]), "a\nb");
    }

    #[test]
    fn retarget_replaces_the_marker_instead_of_stacking_it() {
        let paragraph = Document::parse("hello");
        assert_eq!(
            retarget(&paragraph.blocks[0], Tool::Heading).as_deref(),
            Some("## hello")
        );
        assert_eq!(
            retarget(&paragraph.blocks[0], Tool::Bullet).as_deref(),
            Some("- hello")
        );
        assert_eq!(
            retarget(&paragraph.blocks[0], Tool::CodeBlock).as_deref(),
            Some("```\nhello\n```")
        );

        let heading = Document::parse("### hello");
        assert_eq!(
            retarget(&heading.blocks[0], Tool::Bullet).as_deref(),
            Some("- hello")
        );

        let code = Document::parse("```\nhello\n```");
        assert!(retarget(&code.blocks[0], Tool::CodeBlock).is_none());
    }

    #[test]
    fn retargeted_blocks_parse_back_to_one_block() {
        let paragraph = Document::parse("hello");
        let quoted = retarget(&paragraph.blocks[0], Tool::Quote).unwrap_or_default();
        let reparsed = Document::parse(&quoted);
        assert_eq!(reparsed.blocks.len(), 1);
        assert!(matches!(reparsed.blocks[0].kind, BlockKind::Quote));

        let fenced = retarget(&paragraph.blocks[0], Tool::CodeBlock).unwrap_or_default();
        let reparsed = Document::parse(&fenced);
        assert_eq!(reparsed.blocks.len(), 1);
        assert!(reparsed.blocks[0].kind.is_code());
    }

    #[test]
    fn block_source_drops_only_a_trailing_newline() {
        assert_eq!(normalize_block_source("text\n"), "text");
        assert_eq!(normalize_block_source("text"), "text");
        assert_eq!(normalize_block_source("a\nb\n"), "a\nb");
    }

    #[test]
    fn caret_lands_after_a_fresh_marker_only() {
        let fresh = Document::parse("## ");
        assert_eq!(caret_after_marker(&fresh.blocks[0]), Some(3));

        let filled = Document::parse("## Title");
        assert_eq!(caret_after_marker(&filled.blocks[0]), None);

        let paragraph = Document::parse("");
        assert_eq!(caret_after_marker(&paragraph.blocks[0]), None);
    }

    #[test]
    fn escape_is_consumed_only_by_an_open_block_in_the_block_editor() {
        assert!(escape_outcome(EditorMode::Wysiwyg, Some(0)));
        assert!(escape_outcome(EditorMode::Wysiwyg, Some(3)));
        assert!(!escape_outcome(EditorMode::Wysiwyg, None));
        assert!(!escape_outcome(EditorMode::Source, Some(0)));
        assert!(!escape_outcome(EditorMode::Preview, Some(0)));
        assert!(!escape_outcome(EditorMode::Source, None));
        assert!(!escape_outcome(EditorMode::Preview, None));
    }
}
