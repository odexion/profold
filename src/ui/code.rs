//! A field of many lines, for scripts: line numbers, a tinted line where
//! something is wrong, and Tab and Return that keep to the indentation.
//!
//! The keys are those of the single-line `input`, whose actions it takes,
//! with those for moving between lines added.

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    actions, div, fill, point, prelude::*, px, size, App, Bounds, ClipboardItem, ContentMask,
    Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, GlobalElementId, Hsla, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollHandle, ShapedLine, SharedString, Style,
    TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::UnicodeSegmentation;

use super::input::{
    Backspace, Cancel, Copy, Cut, Delete, DeleteToEnd, DeleteToStart, DeleteWordLeft,
    DeleteWordRight, Down, End, Home, Left, Paste, Right, SelectAll, SelectLeft, SelectRight,
    SelectToEnd, SelectToStart, SelectWordLeft, SelectWordRight, ShowCharacterPalette, Submit, Up,
    WordLeft, WordRight,
};
use crate::theme;

actions!(
    code,
    [
        Indent, Outdent, SelectUp, SelectDown, ToTop, ToBottom, PageUp, PageDown, UndoText,
        RedoText, Comment, Run,
    ]
);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CodeEvent {
    Changed,
    /// Command-Return: run what is written.
    Run,
    /// Escape.
    Cancel,
}

/// The size of the writing, in points, and how far apart its lines are.
const TEXT: f32 = 11.0;
const LINE: f32 = 17.0;
const TAB: usize = 4;
/// Typing without a pause this long is undone as one.
const PAUSE: Duration = Duration::from_millis(700);

pub struct Code {
    focus: FocusHandle,
    text: String,
    /// Where each line starts.
    lines: Vec<usize>,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    selecting: bool,
    /// Which column the caret is making for as it goes up and down.
    column: Option<usize>,
    /// The line with something wrong in it, from 1.
    fault: Option<usize>,
    scroll: ScrollHandle,
    /// Scroll to the caret when next drawn.
    reveal: bool,
    /// The lines last drawn, and from where.
    drawn: Vec<(usize, ShapedLine)>,
    origin: Point<Pixels>,
    before: Vec<(String, Range<usize>)>,
    after: Vec<(String, Range<usize>)>,
    typed: Option<Instant>,
}

impl EventEmitter<CodeEvent> for Code {}

fn starts(text: &str) -> Vec<usize> {
    let mut all = vec![0];
    all.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    all
}

impl Code {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Code {
            focus: cx.focus_handle(),
            text: String::new(),
            lines: vec![0],
            selected: 0..0,
            reversed: false,
            marked: None,
            selecting: false,
            column: None,
            fault: None,
            scroll: ScrollHandle::new(),
            reveal: false,
            drawn: Vec::new(),
            origin: Point::default(),
            before: Vec::new(),
            after: Vec::new(),
            typed: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Put another text in place of this one, which can be undone.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.replace("\r\n", "\n");
        if text == self.text {
            return;
        }
        self.typed = None;
        self.edit(0..self.text.len(), &text, cx);
        self.typed = None;
        self.selected = 0..0;
        self.reversed = false;
        self.reveal = true;
    }

    /// Tint a line and go to it, or with `None` tint none.
    pub fn set_fault(&mut self, line: Option<usize>, cx: &mut Context<Self>) {
        self.fault = line;
        if let Some(n) = line {
            let at = self.lines[(n.max(1) - 1).min(self.lines.len() - 1)];
            self.selected = at..at;
            self.reversed = false;
            self.reveal = true;
        }
        cx.notify();
    }

    fn edit(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Self>) {
        // A run of typing is one step.
        let on = self.typed.is_some_and(|t| t.elapsed() < PAUSE) && new.len() <= 1;
        if !on || self.before.is_empty() {
            self.before.push((self.text.clone(), self.selected.clone()));
            if self.before.len() > 200 {
                self.before.remove(0);
            }
        }
        self.typed = (new.len() <= 1).then(Instant::now);
        self.after.clear();
        self.text.replace_range(range.clone(), new);
        let end = range.start + new.len();
        self.selected = end..end;
        self.reversed = false;
        self.marked = None;
        self.settle(cx);
    }

    /// After the text has changed.
    fn settle(&mut self, cx: &mut Context<Self>) {
        self.lines = starts(&self.text);
        self.fault = None;
        self.column = None;
        self.reveal = true;
        cx.emit(CodeEvent::Changed);
        cx.notify();
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let (from, to) = if back {
            (&mut self.before, &mut self.after)
        } else {
            (&mut self.after, &mut self.before)
        };
        let Some((text, selected)) = from.pop() else {
            return;
        };
        to.push((
            std::mem::replace(&mut self.text, text),
            self.selected.clone(),
        ));
        self.selected = selected;
        self.reversed = false;
        self.marked = None;
        self.typed = None;
        self.settle(cx);
    }

    fn caret(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn line_of(&self, at: usize) -> usize {
        self.lines.partition_point(|s| *s <= at) - 1
    }

    /// A line without the end that breaks it.
    fn line(&self, n: usize) -> Range<usize> {
        let end = self.lines.get(n + 1).map_or(self.text.len(), |e| e - 1);
        self.lines[n]..end
    }

    fn go(&mut self, to: usize, select: bool, cx: &mut Context<Self>) {
        if select {
            let from = if self.reversed {
                self.selected.end
            } else {
                self.selected.start
            };
            self.reversed = to < from;
            self.selected = from.min(to)..from.max(to);
        } else {
            self.selected = to..to;
            self.reversed = false;
        }
        self.column = None;
        self.typed = None;
        self.reveal = true;
        cx.notify();
    }

    fn back(&self, at: usize) -> usize {
        let line = self.line_of(at);
        let from = self.line(line).start;
        if at == from {
            return at.saturating_sub(1);
        }
        self.text[from..at]
            .grapheme_indices(true)
            .next_back()
            .map_or(from, |(i, _)| from + i)
    }

    fn on(&self, at: usize) -> usize {
        self.text[at..]
            .graphemes(true)
            .next()
            .map_or(at, |g| at + g.len())
    }

    fn word_back(&self, at: usize) -> usize {
        let mut to = at;
        for word in [false, true] {
            for (i, c) in self.text[..to].char_indices().rev() {
                if (c.is_alphanumeric() || c == '_') != word {
                    break;
                }
                to = i;
            }
        }
        to
    }

    fn word_on(&self, at: usize) -> usize {
        let mut to = at;
        for word in [false, true] {
            for c in self.text[to..].chars() {
                if (c.is_alphanumeric() || c == '_') != word {
                    break;
                }
                to += c.len_utf8();
            }
        }
        to
    }

    /// Up or down by lines, keeping to the column it set out from.
    fn vertical(&mut self, by: isize, select: bool, cx: &mut Context<Self>) {
        let at = self.caret();
        let n = self.line_of(at);
        let column = self
            .column
            .unwrap_or_else(|| self.text[self.lines[n]..at].chars().count());
        let to = n as isize + by;
        let to = if to < 0 {
            0
        } else if to as usize >= self.lines.len() {
            self.text.len()
        } else {
            let line = self.line(to as usize);
            self.text[line.clone()]
                .char_indices()
                .nth(column)
                .map_or(line.end, |(i, _)| line.start + i)
        };
        self.go(to, select, cx);
        self.column = Some(column);
    }

    /// The start of a line: of what is written on it, then of the line.
    fn start_of_line(&self) -> usize {
        let at = self.caret();
        let line = self.line(self.line_of(at));
        let text = &self.text[line.clone()];
        let first = line.start + text.len() - text.trim_start().len();
        if at == first {
            line.start
        } else {
            first
        }
    }

    fn end_of_line(&self) -> usize {
        self.line(self.line_of(self.caret())).end
    }

    fn cut_out(&mut self, to: usize, cx: &mut Context<Self>) {
        let range = if self.selected.is_empty() {
            let at = self.caret();
            at.min(to)..at.max(to)
        } else {
            self.selected.clone()
        };
        if !range.is_empty() {
            self.edit(range, "", cx);
        }
    }

    /// Change every line the selection touches, and keep it selected.
    fn each_line(&mut self, cx: &mut Context<Self>, f: impl Fn(&str) -> String) {
        let first = self.line_of(self.selected.start);
        let mut last = self.line_of(self.selected.end);
        if last > first && self.selected.end == self.lines[last] {
            last -= 1;
        }
        let range = self.lines[first]..self.line(last).end;
        let old = &self.text[range.clone()];
        let new = old.split('\n').map(f).collect::<Vec<_>>().join("\n");
        if new == *old {
            return;
        }
        let (one, was) = (first == last && self.selected.is_empty(), self.caret());
        let (old_len, new_len) = (old.len(), new.len());
        self.typed = None;
        self.edit(range.clone(), &new, cx);
        self.typed = None;
        self.selected = if one {
            let at = (was + new_len).saturating_sub(old_len).max(range.start);
            at..at
        } else {
            range.start..range.start + new_len
        };
    }

    fn indent(&mut self, _: &Indent, _: &mut Window, cx: &mut Context<Self>) {
        if self.line_of(self.selected.start) == self.line_of(self.selected.end) {
            let at = self.selected.start;
            let column = self.text[self.lines[self.line_of(at)]..at].chars().count();
            let pad = " ".repeat(TAB - column % TAB);
            self.edit(self.selected.clone(), &pad, cx);
        } else {
            self.each_line(cx, |l| {
                if l.trim().is_empty() {
                    l.to_string()
                } else {
                    " ".repeat(TAB) + l
                }
            });
        }
    }

    fn outdent(&mut self, _: &Outdent, _: &mut Window, cx: &mut Context<Self>) {
        self.each_line(cx, |l| {
            let spaces = l.len() - l.trim_start_matches(' ').len();
            l[spaces.min(TAB)..].to_string()
        });
    }

    /// Put a `#` before the lines selected, or take it off if all have one.
    fn comment(&mut self, _: &Comment, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.line_of(self.selected.start)..=self.line_of(self.selected.end);
        let all = range
            .map(|n| self.text[self.line(n)].trim_start())
            .filter(|l| !l.is_empty())
            .all(|l| l.starts_with('#'));
        self.each_line(cx, |l| {
            let pad = l.len() - l.trim_start().len();
            let (pad, rest) = l.split_at(pad);
            if rest.is_empty() {
                l.to_string()
            } else if all {
                let rest = rest.trim_start_matches('#');
                format!("{pad}{}", rest.strip_prefix(' ').unwrap_or(rest))
            } else {
                format!("{pad}# {rest}")
            }
        });
    }

    fn newline(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        // As far in as this line, and further after one that opens a block.
        let at = self.selected.start;
        let line = &self.text[self.lines[self.line_of(at)]..at];
        let mut pad = line.len() - line.trim_start_matches(' ').len();
        if line
            .split('#')
            .next()
            .unwrap_or("")
            .trim_end()
            .ends_with(':')
        {
            pad += TAB;
        }
        let new = format!("\n{}", " ".repeat(pad));
        self.edit(self.selected.clone(), &new, cx);
        self.typed = None;
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.caret();
        let before = &self.text[self.lines[self.line_of(at)]..at];
        // In the indentation, a step of it goes at once.
        let to = if !before.is_empty() && before.chars().all(|c| c == ' ') {
            at - ((before.len() - 1) % TAB + 1)
        } else {
            self.back(at)
        };
        self.cut_out(to, cx);
    }

    fn copied(&self, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            let text = self.text[self.selected.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn at_point(&self, p: Point<Pixels>) -> usize {
        let row = f32::from(p.y - self.origin.y) / LINE;
        let n = (row.floor().max(0.0) as usize).min(self.lines.len() - 1);
        let line = self.line(n);
        match self.drawn.iter().find(|(k, _)| *k == n) {
            Some((_, shaped)) => {
                (line.start + shaped.closest_index_for_x(p.x - self.origin.x)).min(line.end)
            }
            None => line.end,
        }
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        cx.stop_propagation();
        let at = self.at_point(e.position);
        match e.click_count {
            2 => {
                let from = self.word_back(self.word_on(at));
                let to = self.word_on(from);
                self.selected = from..to.max(from);
                self.reversed = false;
            }
            3.. => {
                let line = self.line(self.line_of(at));
                self.selected = line.start..self.on(line.end);
                self.reversed = false;
            }
            _ => {
                self.selecting = true;
                self.go(at, e.modifiers.shift, cx);
            }
        }
        cx.notify();
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.selecting {
            self.go(self.at_point(e.position), true, cx);
        }
    }

    // As the system counts, for its input methods.
    fn from_utf16(&self, at: usize) -> usize {
        let mut n = 0;
        for (i, c) in self.text.char_indices() {
            if n >= at {
                return i;
            }
            n += c.len_utf16();
        }
        self.text.len()
    }

    fn to_utf16(&self, at: usize) -> usize {
        self.text[..at].encode_utf16().count()
    }

    fn range_from(&self, r: &Range<usize>) -> Range<usize> {
        self.from_utf16(r.start)..self.from_utf16(r.end)
    }

    fn range_to(&self, r: &Range<usize>) -> Range<usize> {
        self.to_utf16(r.start)..self.to_utf16(r.end)
    }
}

impl EntityInputHandler for Code {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from(&range);
        actual.replace(self.range_to(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to(&self.selected),
            reversed: self.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.range_from(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        self.edit(range, &new.replace("\r\n", "\n"), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.range_from(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        let from = range.start;
        self.edit(range, new, cx);
        self.marked = (!new.is_empty()).then(|| from..from + new.len());
        if let Some(s) = selected {
            // Counted within what was put in.
            let within = |at: usize| {
                let mut n = 0;
                new.char_indices()
                    .find(|(_, c)| {
                        let here = n >= at;
                        n += c.len_utf16();
                        here
                    })
                    .map_or(new.len(), |(i, _)| i)
            };
            self.selected = from + within(s.start)..from + within(s.end);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let r = self.range_from(&range);
        let n = self.line_of(r.start);
        let (_, shaped) = self.drawn.iter().find(|(k, _)| *k == n)?;
        let x = |at: usize| shaped.x_for_index(at.min(self.line(n).end) - self.lines[n]);
        let y = self.origin.y + px(n as f32 * LINE);
        Some(Bounds::from_corners(
            point(self.origin.x + x(r.start), y),
            point(self.origin.x + x(r.end), y + px(LINE)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.to_utf16(self.at_point(p)))
    }
}

/// How a line is coloured: comments and text apart from the rest.
fn colours(line: &str, plain: Hsla) -> Vec<(usize, Hsla)> {
    let (note, text) = (theme::faint(), theme::muted());
    let mut out: Vec<(usize, Hsla)> = Vec::new();
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((i, c)) = chars.next() {
        let color = match quote {
            Some(q) => {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
                text
            }
            None if c == '#' => {
                out.push((line.len() - i, note));
                return out;
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                text
            }
            None => plain,
        };
        let end = chars.clone().next().map_or(line.len(), |(j, _)| j);
        match out.last_mut() {
            Some((n, last)) if *last == color => *n += end - i,
            _ => out.push((end - i, color)),
        }
    }
    out
}

struct Lines {
    code: Entity<Code>,
}

/// What is painted: everything found before, so that painting only paints.
struct Laid {
    lines: Vec<(usize, ShapedLine)>,
    numbers: Vec<(usize, ShapedLine)>,
    gutter: Pixels,
    /// How far this frame is drawn from where it was laid out, having just
    /// been scrolled to the caret.
    shift: Point<Pixels>,
}

impl IntoElement for Lines {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Lines {
    type RequestLayoutState = ();
    type PrepaintState = Laid;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let code = self.code.read(cx);
        // The type is of one width, so the longest line is the widest.
        let widest = (0..code.lines.len())
            .map(|n| code.text[code.line(n)].chars().count())
            .max()
            .unwrap_or(0);
        let mut style = Style::default();
        let wide = px((widest + 6) as f32 * TEXT * 0.62 + 44.0);
        style.size.width = wide.into();
        style.min_size.width = gpui::relative(1.).into();
        style.size.height = px(code.lines.len() as f32 * LINE + 12.0).into();
        style.min_size.height = gpui::relative(1.).into();
        style.flex_shrink = 0.0;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Laid {
        let code = self.code.read(cx);
        let font = window.text_style().font();
        let plain = theme::text();
        let run = |len: usize, color: Hsla| TextRun {
            len,
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let seen = window.content_mask().bounds;
        let text = window.text_system().clone();
        let caret = code.line_of(code.caret());
        let digits = code.lines.len().to_string().len().max(2);
        let gutter = px(digits as f32 * 6.0 + 16.0);

        // To the caret, when it has moved: in this same frame, for asking
        // for another while drawing one does nothing.
        let mut shift = Point::default();
        if code.reveal {
            let line = code.line(caret);
            let at = code.caret() - line.start;
            let line = code.text[line].to_string();
            let runs = [run(line.len(), plain)];
            let x = text
                .shape_line(line.into(), px(TEXT), &runs, None)
                .x_for_index(at);
            let y = px(caret as f32 * LINE);
            let was = code.scroll.offset();
            let mut to = was;
            let (w, h) = (seen.size.width, seen.size.height);
            to.y = to.y.max(-y).min(h - y - px(LINE + 12.)).min(px(0.));
            let room = w - gutter - px(24.);
            to.x = to.x.max(-x).min((room - x).min(px(0.))).min(px(0.));
            code.scroll.set_offset(to);
            shift = to - was;
            self.code.update(cx, |c, _| c.reveal = false);
        }
        let code = self.code.read(cx);
        let bounds = bounds + shift;
        let first = (f32::from(seen.top() - bounds.top()) / LINE)
            .floor()
            .max(0.0) as usize;
        let last = (f32::from(seen.bottom() - bounds.top()) / LINE)
            .ceil()
            .max(0.0) as usize;
        let (first, last) = (first.min(code.lines.len()), last.min(code.lines.len()));
        let mut lines = Vec::new();
        let mut numbers = Vec::new();
        // The caret's line too if it is off screen, for typing goes there.
        for n in (first..last).chain((!(first..last).contains(&caret)).then_some(caret)) {
            let range = code.line(n);
            let line = &code.text[range.clone()];
            let mut runs: Vec<TextRun> = colours(line, plain)
                .into_iter()
                .map(|(len, c)| run(len, c))
                .collect();
            if let Some(m) = &code.marked {
                let (a, b) = (m.start.max(range.start), m.end.min(range.end));
                if a < b {
                    let (a, b) = (a - range.start, b - range.start);
                    let mut under = run(b - a, plain);
                    under.underline = Some(UnderlineStyle {
                        color: Some(plain),
                        thickness: px(1.),
                        wavy: false,
                    });
                    runs = [run(a, plain), under, run(line.len() - b, plain)]
                        .into_iter()
                        .filter(|r| r.len > 0)
                        .collect();
                }
            }
            let shaped = text.shape_line(line.to_string().into(), px(TEXT), &runs, None);
            lines.push((n, shaped));
            let number: SharedString = (n + 1).to_string().into();
            let color = if code.fault == Some(n + 1) {
                theme::danger()
            } else {
                theme::faint()
            };
            let runs = [run(number.len(), color)];
            numbers.push((n, text.shape_line(number, px(TEXT - 1.5), &runs, None)));
        }
        Laid {
            lines,
            numbers,
            gutter,
            shift,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        laid: &mut Laid,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bounds = bounds + laid.shift;
        let focus = self.code.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.code.clone()),
            cx,
        );
        let seen = window.content_mask().bounds;
        let origin = point(bounds.left() + laid.gutter, bounds.top() + px(6.));
        let y = |n: usize| origin.y + px(n as f32 * LINE);
        let code = self.code.read(cx);
        let (selected, caret, fault) = (code.selected.clone(), code.caret(), code.fault);
        let mut quads = Vec::new();
        if let Some(n) = fault {
            let danger = theme::danger();
            quads.push(fill(
                Bounds::new(
                    point(seen.left(), y(n - 1)),
                    size(seen.size.width, px(LINE)),
                ),
                Hsla { a: 0.12, ..danger },
            ));
        }
        for (n, shaped) in &laid.lines {
            let line = code.line(*n);
            let (a, b) = (selected.start.max(line.start), selected.end.min(line.end));
            if !selected.is_empty() && a <= b && selected.end > line.start {
                let x0 = shaped.x_for_index(a - line.start);
                // The end of a line taken in shows as a sliver after it.
                let past = if selected.end > line.end { 5. } else { 0. };
                let x1 = shaped.x_for_index(b - line.start) + px(past);
                quads.push(fill(
                    Bounds::new(point(origin.x + x0, y(*n)), size(x1 - x0, px(LINE))),
                    theme::selection(),
                ));
            }
        }
        let at = code.line_of(caret);
        let bar = laid.lines.iter().find(|(n, _)| *n == at).map(|(_, l)| {
            let x = l.x_for_index(caret - code.lines[at]);
            fill(
                Bounds::new(
                    point(origin.x + x, y(at) + px(1.)),
                    size(px(1.5), px(LINE - 2.)),
                ),
                theme::caret(),
            )
        });
        let text = Bounds::from_corners(
            point(seen.left() + laid.gutter - px(4.), seen.top()),
            seen.bottom_right(),
        );
        for q in quads {
            window.paint_quad(q);
        }
        window.with_content_mask(Some(ContentMask { bounds: text }), |window| {
            for (n, l) in &laid.lines {
                let _ = l.paint(point(origin.x, y(*n)), px(LINE), window, cx);
            }
            if focus.is_focused(window) {
                if let Some(bar) = bar {
                    window.paint_quad(bar);
                }
            }
        });
        // The numbers stay at the edge as the text goes sideways.
        for (n, l) in &laid.numbers {
            let x = seen.left() + laid.gutter - px(9.) - l.width;
            let _ = l.paint(point(x, y(*n)), px(LINE), window, cx);
        }
        let drawn = std::mem::take(&mut laid.lines);
        self.code.update(cx, |c, _| {
            c.drawn = drawn;
            c.origin = origin;
        });
    }
}

/// The keys it has beyond the single-line field's.
pub fn bind_keys(cx: &mut App) {
    let c = Some("Code");
    cx.bind_keys([
        KeyBinding::new("tab", Indent, c),
        KeyBinding::new("shift-tab", Outdent, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("shift-enter", Submit, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("secondary-enter", Run, c),
        KeyBinding::new("secondary-z", UndoText, c),
        KeyBinding::new("secondary-shift-z", RedoText, c),
        KeyBinding::new("secondary-/", Comment, c),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-up", ToTop, c),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-down", ToBottom, c),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-home", ToTop, c),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-end", ToBottom, c),
    ]);
}

impl Render for Code {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A key that goes to a place, or with shift selects up to it.
        macro_rules! goes {
            ($d:expr, $($action:ty, $select:expr, $to:expr;)*) => {{
                $d$(.on_action(cx.listener(|this, _: &$action, _, cx| {
                    let to: fn(&Self) -> usize = $to;
                    this.go(to(this), $select, cx);
                })))*
            }};
        }
        macro_rules! cuts {
            ($d:expr, $($action:ty, $to:expr;)*) => {{
                $d$(.on_action(cx.listener(|this, _: &$action, _, cx| {
                    let to: fn(&Self) -> usize = $to;
                    this.cut_out(to(this), cx);
                })))*
            }};
        }
        let page = |c: &Self| (f32::from(c.scroll.bounds().size.height) / LINE - 1.0).max(1.0);
        let d = div()
            .id("code")
            .debug_selector(|| "scene-code".into())
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .key_context("Input Code")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .font_family(theme::MONO)
            .text_size(px(TEXT))
            .text_color(theme::text());
        let d = goes!(d,
            Left, false, |c| if c.selected.is_empty() { c.back(c.caret()) } else { c.selected.start };
            Right, false, |c| if c.selected.is_empty() { c.on(c.caret()) } else { c.selected.end };
            SelectLeft, true, |c| c.back(c.caret());
            SelectRight, true, |c| c.on(c.caret());
            WordLeft, false, |c| c.word_back(c.caret());
            WordRight, false, |c| c.word_on(c.caret());
            SelectWordLeft, true, |c| c.word_back(c.caret());
            SelectWordRight, true, |c| c.word_on(c.caret());
            Home, false, Self::start_of_line;
            End, false, Self::end_of_line;
            SelectToStart, true, Self::start_of_line;
            SelectToEnd, true, Self::end_of_line;
            ToTop, false, |_| 0;
            ToBottom, false, |c| c.text.len();
        );
        let d = cuts!(d,
            Delete, |c| c.on(c.caret());
            DeleteWordLeft, |c| c.word_back(c.caret());
            DeleteWordRight, |c| c.word_on(c.caret());
            DeleteToStart, |c| c.lines[c.line_of(c.caret())];
            DeleteToEnd, Self::end_of_line;
        );
        d.on_action(cx.listener(|this, _: &Up, _, cx| this.vertical(-1, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.vertical(1, false, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.vertical(-1, true, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.vertical(1, true, cx)))
            .on_action(cx.listener(move |this, _: &PageUp, _, cx| {
                this.vertical(-(page(this) as isize), false, cx)
            }))
            .on_action(cx.listener(move |this, _: &PageDown, _, cx| {
                this.vertical(page(this) as isize, false, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.selected = 0..this.text.len();
                this.reversed = false;
                cx.notify();
            }))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::outdent))
            .on_action(cx.listener(Self::comment))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(|this, _: &UndoText, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &RedoText, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copied(cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| {
                this.copied(cx);
                let at = this.caret();
                this.cut_out(at, cx);
            }))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    this.typed = None;
                    this.edit(this.selected.clone(), &text.replace("\r\n", "\n"), cx);
                }
            }))
            .on_action(
                cx.listener(|_, _: &ShowCharacterPalette, window, _| {
                    window.show_character_palette()
                }),
            )
            .on_action(cx.listener(|_, _: &Run, _, cx| cx.emit(CodeEvent::Run)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(CodeEvent::Cancel)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(Lines { code: cx.entity() })
    }
}

impl Focusable for Code {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> (Entity<Code>, &mut VisualTestContext) {
        cx.update(|cx| {
            super::super::input::bind_keys(cx);
            bind_keys(cx);
        });
        let (code, cx) = cx.add_window_view(|window, cx| {
            let c = Code::new(cx);
            window.focus(&c.focus);
            c
        });
        cx.run_until_parked();
        (code, cx)
    }

    fn text(code: &Entity<Code>, cx: &mut VisualTestContext) -> String {
        code.update(cx, |c, _| c.text.clone())
    }

    #[gpui::test]
    fn a_script_is_typed_with_its_indentation(cx: &mut TestAppContext) {
        let (code, cx) = open(cx);
        cx.simulate_input("if 1:");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("hold(1)");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("é");
        cx.simulate_keystrokes("enter backspace");
        cx.simulate_input("x");
        assert_eq!(text(&code, cx), "if 1:\n    hold(1)\n    é\nx");
        // Whole lines go in and out, and in and out of a comment.
        cx.simulate_keystrokes("shift-up shift-up tab");
        assert_eq!(text(&code, cx), "if 1:\n        hold(1)\n        é\n    x");
        cx.simulate_keystrokes("shift-tab shift-tab");
        assert_eq!(text(&code, cx), "if 1:\nhold(1)\né\nx");
        cx.simulate_keystrokes("secondary-/");
        assert_eq!(text(&code, cx), "if 1:\n# hold(1)\n# é\n# x");
        cx.simulate_keystrokes("secondary-/ secondary-z secondary-z secondary-z secondary-z");
        assert_eq!(text(&code, cx), "if 1:\n        hold(1)\n        é\n    x");
        cx.simulate_keystrokes("secondary-shift-z");
        assert_eq!(text(&code, cx), "if 1:\n    hold(1)\n    é\nx");
    }

    #[gpui::test]
    fn the_caret_keeps_its_column_and_stays_in_view(cx: &mut TestAppContext) {
        let (code, cx) = open(cx);
        let long: String = (0..200).map(|i| format!("line({i})\n\n")).collect();
        code.update(cx, |c, cx| c.set_text(&long, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("right right right down down down down");
        let at = code.update(cx, |c, _| (c.line_of(c.caret()), c.caret() - c.lines[4]));
        assert_eq!(at, (4, 3));
        assert_eq!(code.update(cx, |c, _| c.scroll.offset().y), px(0.));
        code.update(cx, |c, cx| c.set_fault(Some(390), cx));
        cx.run_until_parked();
        code.update(cx, |c, _| {
            let y = c.origin.y + px(389. * LINE);
            let b = c.scroll.bounds();
            assert!(y >= b.top() && y + px(LINE) <= b.bottom(), "{y:?} {b:?}");
        });
        // Putting in a text can be undone.
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(&code, cx), "");
    }

    #[test]
    fn comments_and_text_are_told_apart() {
        let plain = gpui::black();
        for line in [
            "x = 'a#b' # é",
            "",
            "\"\\\"#\" 'never closed",
            "# only",
            "é",
        ] {
            let n: usize = colours(line, plain).iter().map(|c| c.0).sum();
            assert_eq!(n, line.len(), "{line}");
        }
        let c = colours("x = 'a#b' # c", plain);
        assert_eq!(c.iter().map(|c| c.0).collect::<Vec<_>>(), [4, 5, 1, 3]);
    }
}
