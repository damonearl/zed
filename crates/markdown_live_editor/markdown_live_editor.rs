use std::{any::TypeId, ops::Range, sync::Arc};

use editor::{
    Addon, Anchor, Editor, EditorEvent, FoldPlaceholder, HighlightKey, MultiBufferOffset, ToPoint,
    display_map::{Crease, CreaseId},
};
use gpui::{
    AnyElement, App, Context, Entity, FontStyle, FontWeight, HighlightStyle, StrikethroughStyle,
    Subscription, WeakEntity, Window, px,
};
use multi_buffer::ExcerptInfo;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use ui::{Tooltip, prelude::*};

struct MarkdownConcealment;

pub struct MarkdownEditorAddon {
    decorator: Entity<MarkdownLiveDecorator>,
}

impl Addon for MarkdownEditorAddon {
    fn to_any(&self) -> &dyn std::any::Any {
        self
    }

    fn to_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn render_buffer_header_controls(
        &self,
        _excerpt_info: &ExcerptInfo,
        _window: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let enabled = self.decorator.read(cx).live_preview_enabled;
        let decorator = self.decorator.downgrade();

        Some(
            IconButton::new("markdown-live-preview-toggle", IconName::Eye)
                .icon_size(IconSize::Small)
                .style(if enabled {
                    ButtonStyle::Filled
                } else {
                    ButtonStyle::Subtle
                })
                .tooltip(Tooltip::text(if enabled {
                    "Disable Live Preview"
                } else {
                    "Enable Live Preview"
                }))
                .on_click(move |_, _window, cx| {
                    decorator
                        .update(cx, |decorator, cx| decorator.toggle_live_preview(cx))
                        .ok();
                })
                .into_any_element(),
        )
    }
}

struct MarkerRange {
    start: usize,
    end: usize,
    row: u32,
}

struct MarkdownLiveDecorator {
    editor: WeakEntity<Editor>,
    markers: Vec<MarkerRange>,
    crease_ids: Vec<CreaseId>,
    cursor_row: u32,
    live_preview_enabled: bool,
    _subscription: Subscription,
}

impl MarkdownLiveDecorator {
    fn new(window: &mut Window, cx: &mut Context<Editor>) -> Entity<Self> {
        let editor = cx.entity();

        cx.new(|cx| {
            let subscription = cx.subscribe_in(
                &editor,
                window,
                |this: &mut MarkdownLiveDecorator, editor, event: &EditorEvent, window, cx| {
                    this.handle_event(editor, event, window, cx);
                },
            );

            let mut decorator = Self {
                editor: editor.downgrade(),
                markers: Vec::new(),
                crease_ids: Vec::new(),
                cursor_row: 0,
                live_preview_enabled: true,
                _subscription: subscription,
            };

            decorator.reparse_and_apply(cx);
            decorator
        })
    }

    fn handle_event(
        &mut self,
        editor: &Entity<Editor>,
        event: &EditorEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Edited { .. } | EditorEvent::DirtyChanged => {
                self.reparse_and_apply(cx);
            }
            EditorEvent::SelectionsChanged { .. } => {
                self.update_cursor_reveals(editor, cx);
            }
            _ => {}
        }
    }

    fn toggle_live_preview(&mut self, cx: &mut Context<Self>) {
        self.live_preview_enabled = !self.live_preview_enabled;
        if self.live_preview_enabled {
            self.reparse_and_apply(cx);
        } else {
            self.clear_decorations(cx);
        }
    }

    fn clear_decorations(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let old_crease_ids = std::mem::take(&mut self.crease_ids);
        editor.update(cx, |editor, cx| {
            editor.remove_creases(old_crease_ids, cx);
            editor.clear_highlights(HighlightKey::MarkdownBold, cx);
            editor.clear_highlights(HighlightKey::MarkdownHeading, cx);
            editor.clear_highlights(HighlightKey::MarkdownItalic, cx);
            editor.clear_highlights(HighlightKey::MarkdownStrikethrough, cx);
        });
        self.markers.clear();
    }

    fn reparse_and_apply(&mut self, cx: &mut Context<Self>) {
        if !self.live_preview_enabled {
            return;
        }
        let Some(editor) = self.editor.upgrade() else {
            return;
        };

        let old_crease_ids = std::mem::take(&mut self.crease_ids);
        let cursor_row = self.cursor_row;

        let (new_markers, new_crease_ids) = editor.update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let text = snapshot.text();
            let new_markers = collect_marker_ranges(&text, &snapshot);
            let styled = collect_styled_ranges(&text, &snapshot);

            editor.remove_creases(old_crease_ids, cx);
            editor.clear_highlights(HighlightKey::MarkdownBold, cx);
            editor.clear_highlights(HighlightKey::MarkdownHeading, cx);
            editor.clear_highlights(HighlightKey::MarkdownItalic, cx);
            editor.clear_highlights(HighlightKey::MarkdownStrikethrough, cx);

            let placeholder = concealment_placeholder();
            let creases: Vec<Crease<Anchor>> = new_markers
                .iter()
                .filter(|m| m.row != cursor_row)
                .map(|m| {
                    let start = snapshot.anchor_before(MultiBufferOffset(m.start));
                    let end = snapshot.anchor_after(MultiBufferOffset(m.end));
                    Crease::Inline {
                        range: start..end,
                        placeholder: placeholder.clone(),
                        render_toggle: None,
                        render_trailer: None,
                        metadata: None,
                    }
                })
                .collect();

            let new_crease_ids = editor.insert_creases(creases, cx);

            if !styled.bold.is_empty() {
                editor.highlight_text(HighlightKey::MarkdownBold, styled.bold, bold_style(), cx);
            }
            if !styled.italic.is_empty() {
                editor.highlight_text(
                    HighlightKey::MarkdownItalic,
                    styled.italic,
                    italic_style(),
                    cx,
                );
            }
            if !styled.strikethrough.is_empty() {
                editor.highlight_text(
                    HighlightKey::MarkdownStrikethrough,
                    styled.strikethrough,
                    strikethrough_style(),
                    cx,
                );
            }
            if !styled.heading.is_empty() {
                editor.highlight_text(
                    HighlightKey::MarkdownHeading,
                    styled.heading,
                    heading_style(),
                    cx,
                );
            }

            (new_markers, new_crease_ids)
        });

        self.markers = new_markers;
        self.crease_ids = new_crease_ids;
    }

    fn update_cursor_reveals(&mut self, editor: &Entity<Editor>, cx: &mut Context<Self>) {
        let new_cursor_row = editor.update(cx, |editor, cx| {
            let cursor_anchor = editor.selections.newest_anchor().head();
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            cursor_anchor.to_point(&snapshot).row
        });

        if new_cursor_row == self.cursor_row {
            return;
        }
        self.cursor_row = new_cursor_row;

        let old_crease_ids = std::mem::take(&mut self.crease_ids);
        let cursor_row = self.cursor_row;
        let marker_data: Vec<(usize, usize, u32)> = self
            .markers
            .iter()
            .map(|m| (m.start, m.end, m.row))
            .collect();

        let new_crease_ids = editor.update(cx, |editor, cx| {
            editor.remove_creases(old_crease_ids, cx);

            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let placeholder = concealment_placeholder();
            let creases: Vec<Crease<Anchor>> = marker_data
                .iter()
                .filter(|(_, _, row)| *row != cursor_row)
                .map(|(start, end, _)| {
                    let start_anchor = snapshot.anchor_before(MultiBufferOffset(*start));
                    let end_anchor = snapshot.anchor_after(MultiBufferOffset(*end));
                    Crease::Inline {
                        range: start_anchor..end_anchor,
                        placeholder: placeholder.clone(),
                        render_toggle: None,
                        render_trailer: None,
                        metadata: None,
                    }
                })
                .collect();

            editor.insert_creases(creases, cx)
        });

        self.crease_ids = new_crease_ids;
    }
}

fn concealment_placeholder() -> FoldPlaceholder {
    FoldPlaceholder {
        render: Arc::new(|_, _, _| gpui::Empty.into_any_element()),
        constrain_width: false,
        merge_adjacent: false,
        type_tag: Some(TypeId::of::<MarkdownConcealment>()),
        collapsed_text: None,
    }
}

fn bold_style() -> HighlightStyle {
    HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    }
}

fn italic_style() -> HighlightStyle {
    HighlightStyle {
        font_style: Some(FontStyle::Italic),
        ..Default::default()
    }
}

fn heading_style() -> HighlightStyle {
    HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    }
}

fn strikethrough_style() -> HighlightStyle {
    HighlightStyle {
        strikethrough: Some(StrikethroughStyle {
            thickness: px(1.0),
            color: None,
        }),
        ..Default::default()
    }
}

struct StyledRanges {
    bold: Vec<Range<Anchor>>,
    italic: Vec<Range<Anchor>>,
    strikethrough: Vec<Range<Anchor>>,
    heading: Vec<Range<Anchor>>,
}

#[derive(Clone, Copy)]
enum ActiveSpanKind {
    Bold,
    Italic,
    Strikethrough,
}

fn collect_styled_ranges(
    source: &str,
    snapshot: &editor::MultiBufferSnapshot,
) -> StyledRanges {
    let mut bold: Vec<Range<Anchor>> = Vec::new();
    let mut italic: Vec<Range<Anchor>> = Vec::new();
    let mut strikethrough: Vec<Range<Anchor>> = Vec::new();
    let mut heading: Vec<Range<Anchor>> = Vec::new();
    let mut active: Vec<ActiveSpanKind> = Vec::new();
    let mut in_heading = false;

    for (event, range) in Parser::new_ext(source, Options::all()).into_offset_iter() {
        match event {
            Event::Start(Tag::Strong) => active.push(ActiveSpanKind::Bold),
            Event::Start(Tag::Emphasis) => active.push(ActiveSpanKind::Italic),
            Event::Start(Tag::Strikethrough) => active.push(ActiveSpanKind::Strikethrough),
            Event::Start(Tag::Heading { .. }) => in_heading = true,
            Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough) => {
                active.pop();
            }
            Event::End(TagEnd::Heading(_)) => in_heading = false,
            Event::Text(_) if !active.is_empty() || in_heading => {
                let start = snapshot.anchor_before(MultiBufferOffset(range.start));
                let end = snapshot.anchor_after(MultiBufferOffset(range.end));
                for kind in &active {
                    match kind {
                        ActiveSpanKind::Bold => bold.push(start..end),
                        ActiveSpanKind::Italic => italic.push(start..end),
                        ActiveSpanKind::Strikethrough => strikethrough.push(start..end),
                    }
                }
                if in_heading {
                    heading.push(start..end);
                }
            }
            _ => {}
        }
    }

    StyledRanges {
        bold,
        italic,
        strikethrough,
        heading,
    }
}

struct InlineSpan {
    span_start: usize,
    first_text_start: Option<usize>,
    last_text_end: usize,
    delimiter_len: usize,
}

fn collect_marker_ranges(
    source: &str,
    snapshot: &editor::MultiBufferSnapshot,
) -> Vec<MarkerRange> {
    collect_source_marker_ranges(source)
        .into_iter()
        .map(|range| {
            let row = snapshot.offset_to_point(MultiBufferOffset(range.start)).row;
            MarkerRange {
                start: range.start,
                end: range.end,
                row,
            }
        })
        .collect()
}

/// Returns byte ranges of markdown syntax markers (delimiters like `**`, `*`, `_`, `` ` ``, `# `).
/// These ranges are positions in the source string where the visible marker characters sit.
fn collect_source_marker_ranges(source: &str) -> Vec<Range<usize>> {
    let mut markers: Vec<Range<usize>> = Vec::new();
    let mut span_stack: Vec<InlineSpan> = Vec::new();
    let mut heading_start: Option<usize> = None;

    for (event, range) in Parser::new_ext(source, Options::all()).into_offset_iter() {
        match event {
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough) => {
                // If a heading was open and we haven't seen its text yet, emit the heading prefix.
                if let Some(h_start) = heading_start.take() {
                    if h_start < range.start {
                        markers.push(h_start..range.start);
                    }
                }
                // If an outer span has not yet seen its first text, emit its opening marker now.
                if let Some(outer) = span_stack.last_mut() {
                    if outer.first_text_start.is_none() {
                        outer.first_text_start = Some(range.start);
                        outer.delimiter_len = range.start.saturating_sub(outer.span_start);
                        if outer.delimiter_len > 0 {
                            markers.push(outer.span_start..range.start);
                        }
                    }
                    outer.last_text_end = range.end;
                }
                span_stack.push(InlineSpan {
                    span_start: range.start,
                    first_text_start: None,
                    last_text_end: range.end,
                    delimiter_len: 0,
                });
            }

            Event::Text(_) => {
                if let Some(h_start) = heading_start.take() {
                    if h_start < range.start {
                        markers.push(h_start..range.start);
                    }
                }
                if let Some(span) = span_stack.last_mut() {
                    if span.first_text_start.is_none() {
                        span.first_text_start = Some(range.start);
                        span.delimiter_len = range.start.saturating_sub(span.span_start);
                        if span.delimiter_len > 0 {
                            markers.push(span.span_start..range.start);
                        }
                    }
                    span.last_text_end = range.end;
                }
            }

            Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough) => {
                if let Some(span) = span_stack.pop() {
                    if span.delimiter_len > 0 {
                        let closing_end = span.last_text_end + span.delimiter_len;
                        if closing_end <= source.len() {
                            markers.push(span.last_text_end..closing_end);
                        }
                    }
                    // Update the enclosing span's last_text_end so nested content counts.
                    if let Some(outer) = span_stack.last_mut() {
                        outer.last_text_end = closing_end(span.last_text_end, span.delimiter_len, source.len());
                    }
                }
            }

            Event::Code(_) => {
                if let Some(h_start) = heading_start.take() {
                    if h_start < range.start {
                        markers.push(h_start..range.start);
                    }
                }
                if range.len() >= 2 {
                    let text = &source[range.clone()];
                    let opening_ticks = text.chars().take_while(|&c| c == '`').count();
                    let closing_ticks = opening_ticks;
                    if opening_ticks > 0 && range.len() > opening_ticks + closing_ticks {
                        markers.push(range.start..range.start + opening_ticks);
                        markers.push(range.end - closing_ticks..range.end);
                    }
                }
            }

            Event::Start(Tag::Heading { .. }) => {
                heading_start = Some(range.start);
            }

            Event::End(TagEnd::Heading(_)) => {
                heading_start = None;
            }

            _ => {}
        }
    }

    markers
}

fn closing_end(last_text_end: usize, delimiter_len: usize, source_len: usize) -> usize {
    (last_text_end + delimiter_len).min(source_len)
}

fn is_markdown_editor(editor: &Editor, cx: &App) -> bool {
    editor
        .buffer()
        .read(cx)
        .as_singleton()
        .map_or(false, |buffer| {
            buffer
                .read(cx)
                .file()
                .and_then(|file| file.path().extension())
                .map_or(false, |ext| {
                    ext == "md" || ext == "markdown" || ext == "mdx"
                })
        })
}

pub fn init(cx: &mut App) {
    cx.observe_new(|editor: &mut Editor, window, cx| {
        let Some(window) = window else {
            return;
        };
        if !is_markdown_editor(editor, cx) {
            return;
        }
        let decorator = MarkdownLiveDecorator::new(window, cx);
        editor.register_addon(MarkdownEditorAddon { decorator });
    })
    .detach();
}
