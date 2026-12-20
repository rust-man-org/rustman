//! A 2 px indeterminate progress bar: an accent segment sweeping left to
//! right, eased so it lingers in the middle. It animates itself from frame
//! to frame, so a loading view is not rebuilt just to move it.

use std::time::{Duration, Instant};

use iced::advanced::widget::{Tree, Widget};
use iced::advanced::{Clipboard, Layout, Shell, layout, mouse, renderer};
use iced::{Background, Color, Element, Event, Length, Rectangle, Size, window};

use crate::ui::theme::{TAB_INDICATOR, Tokens};

/// One sweep.
const CYCLE: Duration = Duration::from_millis(1300);
/// Segment length as a fraction of the track.
const SEGMENT: f32 = 0.28;
/// Time between the bar's frames.
const FRAME: Duration = Duration::from_millis(33);

/// How far into the current sweep `elapsed` is, in `0.0..1.0`.
fn phase(elapsed: Duration) -> f32 {
    elapsed.as_secs_f32().rem_euclid(CYCLE.as_secs_f32()) / CYCLE.as_secs_f32()
}

/// The visible part of the segment at `phase`, as `(start, end)` fractions
/// of the track, clipped to `0.0..=1.0`.
pub fn segment(phase: f32) -> (f32, f32) {
    let p = phase.clamp(0.0, 1.0);
    let eased = p * p * (3.0 - 2.0 * p);
    let left = -SEGMENT + eased * (1.0 + SEGMENT);
    (left.max(0.0), (left + SEGMENT).min(1.0))
}

pub struct Indeterminate {
    color: Color,
    started: Instant,
    phase: f32,
}

/// A bar sweeping since `started`.
pub fn indeterminate(t: &Tokens, started: Instant) -> Indeterminate {
    Indeterminate {
        color: t.accent,
        started,
        phase: phase(started.elapsed()),
    }
}

impl<M, Theme, Renderer: renderer::Renderer> Widget<M, Theme, Renderer> for Indeterminate {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(TAB_INDICATOR))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fixed(TAB_INDICATOR))
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            self.phase = phase(now.saturating_duration_since(self.started));
            shell.request_redraw_at(*now + FRAME);
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let b = layout.bounds();
        let (start, end) = segment(self.phase);
        if end <= start {
            return;
        }
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle {
                    x: b.x + b.width * start,
                    width: b.width * (end - start),
                    ..b
                },
                ..Default::default()
            },
            Background::Color(self.color),
        );
    }
}

impl<'a, M: 'a, Theme: 'a, Renderer: renderer::Renderer + 'a> From<Indeterminate>
    for Element<'a, M, Theme, Renderer>
{
    fn from(bar: Indeterminate) -> Self {
        Element::new(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_segment_enters_from_the_left_and_leaves_on_the_right() {
        assert_eq!(segment(0.0), (0.0, 0.0));
        assert_eq!(segment(1.0), (1.0, 1.0));
        let (start, end) = segment(0.5);
        assert!(start > 0.0 && end < 1.0);
        assert!((end - start - SEGMENT).abs() < 1e-6, "full length mid-sweep");
    }

    #[test]
    fn the_segment_only_moves_forward() {
        let mut last = segment(0.0).0;
        for i in 1..=100u8 {
            let (start, end) = segment(f32::from(i) / 100.0);
            assert!(start >= last && end >= start);
            last = start;
        }
    }

    #[test]
    fn phase_wraps_every_cycle() {
        assert_eq!(phase(Duration::ZERO), 0.0);
        assert_eq!(phase(CYCLE), 0.0);
        assert!((phase(CYCLE / 2) - 0.5).abs() < 1e-3);
    }

    /// Each frame moves the bar and asks for the next one, publishing
    /// nothing: the view around it is never rebuilt to animate it.
    #[test]
    fn the_bar_moves_itself_frame_to_frame() {
        let started = Instant::now();
        let mut bar = Indeterminate {
            color: Color::WHITE,
            started,
            phase: 0.0,
        };
        let mut messages: Vec<()> = Vec::new();
        let mut shell = Shell::new(&mut messages);
        let node = layout::Node::new(Size::new(100.0, TAB_INDICATOR));
        let now = started + CYCLE / 2;
        let frame = Event::Window(window::Event::RedrawRequested(now));
        Widget::<(), iced::Theme, ()>::update(
            &mut bar,
            &mut Tree::empty(),
            &frame,
            Layout::new(&node),
            mouse::Cursor::Unavailable,
            &(),
            &mut iced::advanced::clipboard::Null,
            &mut shell,
            &Rectangle::default(),
        );
        assert!((bar.phase - 0.5).abs() < 1e-3);
        assert_eq!(shell.redraw_request(), window::RedrawRequest::At(now + FRAME));
        drop(shell);
        assert!(messages.is_empty());
    }
}
