//! Bridges the response body's virtual rows to the window text selection.
//! A selection endpoint is a content key: a byte offset into the shown
//! doc's text. Keys don't depend on which rows are painted, so a selection
//! whose start has scrolled away still paints and copies.
//! Mirrors the diff viewer's bridge in `gpui-component/src/diff/selection.rs`.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::{
    ScrollbarHandle as _, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun,
};
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, HighlightStyle, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, StyledText, TextLayout,
    UniformListScrollHandle, Window,
};
use zinne_workspace::body::BodyDoc;

/// One painted row's text, recorded each frame for hit testing.
struct BodyRun {
    line: usize,
    /// Byte offset of the row's text in its line: past 0 on a wrapped
    /// line's later rows.
    offset: usize,
    /// The row's text as drawn, `…` included when clipped.
    text: SharedString,
    /// Bytes of `text` that are the line's own (before any `…`).
    drawn_len: usize,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
}

impl BodyRun {
    /// The character edge nearest `x`, as a text cursor lands: a drag
    /// takes in a character once it passes the character's middle.
    fn nearest_index(&self, x: Pixels) -> usize {
        self.layout
            .line_layouts()
            .first()
            .map_or(0, |l| {
                l.unwrapped_layout
                    .closest_index_for_x(x - self.bounds.left())
            })
            .min(self.drawn_len)
    }
}

/// The rows painted in the last frame, and where the list sat.
#[derive(Default)]
pub struct BodyGeometry {
    bounds: Bounds<Pixels>,
    scroll_offset: Point<Pixels>,
    /// A double or triple click being resolved: `(click count, window
    /// position, anchor resolved)`. The selection asks for the anchor key,
    /// then the cursor key; they are the word's (or line's) two ends.
    multi_click: Cell<Option<(usize, Point<Pixels>, bool)>>,
    runs: Vec<BodyRun>,
}

impl BodyGeometry {
    /// The list's width in the last frame; zero before it was painted.
    pub fn width(&self) -> Pixels {
        self.bounds.size.width
    }

    /// The line and byte offset that the topmost row in view, painted in
    /// the last frame, starts at.
    pub fn top(&self) -> Option<(usize, usize)> {
        self.runs
            .iter()
            .filter(|r| r.bounds.bottom() > self.bounds.top())
            .min_by(|a, b| f32::from(a.bounds.top()).total_cmp(&f32::from(b.bounds.top())))
            .map(|r| (r.line, r.offset))
    }

    /// The content key under `point` (in the list's content coordinates, as
    /// the window selection reports it): the nearest painted row, clamped to
    /// its drawn text. Above a row is its start, below it its end.
    pub fn key_at(&self, point: Point<Pixels>, doc: &BodyDoc) -> Option<u64> {
        if let Some((count, position, cursor)) = self.multi_click.get() {
            let run = self.run_at(position)?;
            if run.line >= doc.line_count() {
                return None;
            }
            let ix = run
                .layout
                .index_for_position(position)
                .unwrap_or_else(|ix| ix)
                .min(run.drawn_len);
            let range = if count >= 3 {
                0..run.drawn_len
            } else {
                word_range(&run.text[..run.drawn_len], ix)?
            };
            self.multi_click
                .set((!cursor).then_some((count, position, true)));
            let ix = if cursor { range.end } else { range.start };
            return Some((doc.line_start(run.line) + run.offset + ix) as u64);
        }
        let point = point + self.bounds.origin + self.scroll_offset;
        let run = self.run_at(point)?;
        if run.line >= doc.line_count() {
            return None;
        }
        let ix = if point.y < run.bounds.top() {
            0
        } else if point.y >= run.bounds.bottom() {
            run.drawn_len
        } else {
            run.nearest_index(point.x)
        };
        Some((doc.line_start(run.line) + run.offset + ix) as u64)
    }

    /// The painted row nearest a window point.
    fn run_at(&self, point: Point<Pixels>) -> Option<&BodyRun> {
        self.runs.iter().min_by(|a, b| {
            line_distance(point, a.bounds)
                .cmp(&line_distance(point, b.bounds))
                .then_with(|| distance(point, a.bounds).total_cmp(&distance(point, b.bounds)))
        })
    }
}

/// The word around byte `offset` of `text`, matching the window selection's
/// own word rule: letters, digits and `_` join; a run of spaces is a word;
/// any other character stands alone. Bounded to 128 characters a side.
fn word_range(text: &str, mut offset: usize) -> Option<Range<usize>> {
    offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let character = text[offset..].chars().next()?;
    let class = |c: char| {
        if c == '_' || c.is_alphanumeric() {
            1
        } else if c.is_whitespace() {
            2
        } else {
            0
        }
    };
    let kind = class(character);
    let joins = |c: &char| kind != 0 && class(*c) == kind;
    let start = text[..offset]
        .chars()
        .rev()
        .take(128)
        .take_while(joins)
        .fold(offset, |o, c| o - c.len_utf8());
    let end = offset + character.len_utf8();
    let end = text[end..]
        .chars()
        .take(128)
        .take_while(joins)
        .fold(end, |o, c| o + c.len_utf8());
    Some(start..end)
}

/// `range` clamped to `text` and widened to whole characters. A key from a
/// frame painted before the shown doc changed can fall inside a character.
pub fn snap_to_chars(text: &str, range: Range<usize>) -> Range<usize> {
    let mut start = range.start.min(text.len());
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = range.end.min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    start..end
}

/// Rows in the point's band first, then the closest band.
fn line_distance(point: Point<Pixels>, bounds: Bounds<Pixels>) -> (bool, u32) {
    let outside = point.y < bounds.top() || point.y >= bounds.bottom();
    let d: f32 = (point.y - bounds.center().y).abs().into();
    (outside, d.to_bits())
}

fn distance(point: Point<Pixels>, bounds: Bounds<Pixels>) -> f32 {
    let zero = gpui_kit::px(0.);
    let dx: f32 = (bounds.left() - point.x)
        .max(point.x - bounds.right())
        .max(zero)
        .into();
    let dy: f32 = (bounds.top() - point.y)
        .max(point.y - bounds.bottom())
        .max(zero)
        .into();
    dx * dx + dy * dy
}

/// `highlights` (non-overlapping, as `row_highlights` makes them) with the
/// `selected` range's background set to `color`. Text colours are kept, and
/// search marks (the only backgrounds) stay visible over the selection.
pub fn with_selection(
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    selected: Option<Range<usize>>,
    color: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(selected) = selected.filter(|r| r.start < r.end) else {
        return highlights;
    };
    let mut cuts: Vec<usize> = highlights
        .iter()
        .flat_map(|(r, _)| [r.start, r.end])
        .chain([selected.start, selected.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let (start, end) = (w[0], w[1]);
            let style = highlights
                .iter()
                .find(|(r, _)| r.start <= start && end <= r.end)
                .map(|(_, s)| *s);
            let inside = selected.start <= start && end <= selected.end;
            match (style, inside) {
                (None, false) => None,
                (style, inside) => {
                    let mut style = style.unwrap_or_default();
                    // A search mark keeps its own background.
                    if inside && style.background_color.is_none() {
                        style.background_color = Some(color);
                    }
                    Some((start..end, style))
                }
            }
        })
        .collect()
}

/// A row's text, recording where it was laid out for the selection.
pub struct BodyText {
    line: usize,
    offset: usize,
    text: SharedString,
    drawn_len: usize,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    geometry: Rc<RefCell<BodyGeometry>>,
    styled: Option<StyledText>,
}

impl BodyText {
    /// `highlights` already carry the selection (see [`with_selection`]).
    /// `text` starts `offset` bytes into `line`.
    pub fn new(
        line: usize,
        offset: usize,
        text: SharedString,
        drawn_len: usize,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        geometry: Rc<RefCell<BodyGeometry>>,
    ) -> Self {
        BodyText {
            line,
            offset,
            text,
            drawn_len,
            highlights,
            geometry,
            styled: None,
        }
    }
}

impl IntoElement for BodyText {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for BodyText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let highlights = std::mem::take(&mut self.highlights);
        let styled = self
            .styled
            .insert(StyledText::new(self.text.clone()).with_highlights(highlights));
        styled.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let styled = self.styled.as_mut().expect("laid out");
        styled.prepaint(id, inspector, bounds, &mut (), window, cx);
        self.geometry.borrow_mut().runs.push(BodyRun {
            line: self.line,
            offset: self.offset,
            text: self.text.clone(),
            drawn_len: self.drawn_len,
            layout: styled.layout().clone(),
            bounds,
        });
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let styled = self.styled.as_mut().expect("laid out");
        styled.paint(id, inspector, bounds, &mut (), &mut (), window, cx);
    }
}

/// Wraps the body's list: registers it with the window selection each frame.
pub struct BodySelectionLayer {
    child: AnyElement,
    scroll: UniformListScrollHandle,
    selection: TextSelectionHandle,
    geometry: Rc<RefCell<BodyGeometry>>,
    /// Line starts of the painted rows, for reading order.
    doc: std::sync::Arc<BodyDoc>,
}

impl BodySelectionLayer {
    pub fn new(
        child: AnyElement,
        scroll: UniformListScrollHandle,
        selection: TextSelectionHandle,
        geometry: Rc<RefCell<BodyGeometry>>,
        doc: std::sync::Arc<BodyDoc>,
    ) -> Self {
        BodySelectionLayer {
            child,
            scroll,
            selection,
            geometry,
            doc,
        }
    }
}

impl IntoElement for BodySelectionLayer {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for BodySelectionLayer {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::NamedInteger(
            "body-selection".into(),
            self.selection.entity_id().as_u64(),
        ))
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        {
            let mut geometry = self.geometry.borrow_mut();
            geometry.runs.clear();
            geometry.bounds = bounds;
        }
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        let offset = self.scroll.offset();
        self.geometry.borrow_mut().scroll_offset = offset;
        let text_bounds = self
            .geometry
            .borrow()
            .runs
            .iter()
            .map(|r| r.bounds)
            .collect();
        self.selection.register(
            TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_scroll_offset(offset)
                .with_text_bounds(text_bounds)
                .with_rendered_element(&self.selection, window, cx),
            window,
            cx,
        );
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let runs: Vec<_> = self
            .geometry
            .borrow()
            .runs
            .iter()
            .filter(|r| r.line < self.doc.line_count())
            .map(|r| {
                TextSelectionRun::new(r.text.clone(), r.layout.clone(), r.bounds)
                    .with_document_order((self.doc.line_start(r.line) + r.offset) as u64)
            })
            .collect();
        self.selection.update_runs(&runs, cx);
        // Capture-phase, so the click count is known before the selection
        // resolves its keys.
        window.on_mouse_event({
            let geometry = self.geometry.clone();
            move |event: &MouseDownEvent, phase, _, _| {
                if phase.capture() && event.button == MouseButton::Left {
                    let multi = (event.click_count >= 2).then_some((
                        event.click_count,
                        event.position,
                        false,
                    ));
                    geometry.borrow().multi_click.set(multi);
                }
            }
        });
        // Any move or release ends the multi-click.
        let geometry = self.geometry.clone();
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, _, _| {
            if phase.capture() {
                geometry.borrow().multi_click.set(None);
            }
        });
        let geometry = self.geometry.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
            if phase.capture() {
                geometry.borrow().multi_click.set(None);
            }
        });
        self.child.paint(window, cx);
    }
}
