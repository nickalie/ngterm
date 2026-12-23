//! The thin bar under a session's name while the terminal on top reports progress (upstream's `SidebarProgressBar`,
//! OSC 9;4): the track with a fill for the percent, the whole width for an error or a pause with no number, and a
//! segment that slides for an indeterminate report, still while the desktop reduces motion.

use std::time::Duration;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px, relative, rgb,
};
use ngterm_core::model::progress::{PaneProgress, ProgressState, ShownProgress};

use super::look::{BADGE_RED, color};
use crate::titlebar::BLOCKED_DEFAULT;

pub(super) const HEIGHT: f32 = 2.;
/// The space between the line of text over the bar and the bar.
pub(super) const TOP_GAP: f32 = 1.;
const RADIUS: f32 = 1.;
const TRACK: u32 = 0x003B_3D47;
/// macOS `systemBlue`, as the sidebar's drop indicator.
const RUNNING: u32 = 0x000A_84FF;
/// The sliding segment's share of the bar and the time of one pass.
const SEGMENT: f32 = 0.3;
const PASS: Duration = Duration::from_millis(1400);
const FPS: f32 = 30.;

fn fill(state: ProgressState) -> Hsla {
    match state {
        ProgressState::Set | ProgressState::Indeterminate => rgb(RUNNING).into(),
        ProgressState::Error => color(BADGE_RED, 1.),
        ProgressState::Pause => color(BLOCKED_DEFAULT, 1.),
    }
}

/// The filled share of the bar.
fn share(progress: PaneProgress) -> f32 {
    progress
        .percent
        .map_or(1., |percent| f32::from(percent.min(100)) / 100.)
}

/// Where the sliding segment starts at `delta` of a pass: from out of sight on the left to out of sight on the right.
fn segment_at(delta: f32) -> f32 {
    delta * (1. + SEGMENT) - SEGMENT
}

pub(super) fn bar(shown: ShownProgress, animate: bool) -> impl IntoElement {
    let label = SharedString::from(shown.label());
    let value = label.clone();
    let ink = fill(shown.progress.state);
    let part = div().absolute().top_0().h_full().rounded(px(RADIUS)).bg(ink);
    let part: AnyElement = match (shown.progress.state, animate) {
        (ProgressState::Indeterminate, true) => part
            .w(relative(SEGMENT))
            .debug_selector(|| "session-progress-sliding".to_owned())
            .with_animation(
                "session-progress-slide",
                Animation::new(PASS).repeat().with_max_fps(FPS),
                |part, delta| part.left(relative(segment_at(delta))),
            )
            .into_any_element(),
        (ProgressState::Indeterminate, false) => part
            .w(relative(SEGMENT))
            .left(relative((1. - SEGMENT) / 2.))
            .debug_selector(|| "session-progress-still".to_owned())
            .into_any_element(),
        _ => part
            .left_0()
            .w(relative(share(shown.progress)))
            .debug_selector(|| "session-progress-fill".to_owned())
            .into_any_element(),
    };
    div()
        .id("session-progress")
        .debug_selector(|| "session-progress".to_owned())
        .accessibility_id("session-progress")
        .role(gpui_kit::Role::ProgressIndicator)
        .aria_value(value)
        .relative()
        .w_full()
        .h(px(HEIGHT))
        .rounded(px(RADIUS))
        .overflow_hidden()
        .bg(rgb(TRACK))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(part)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fill_follows_the_percent_and_is_whole_without_one() {
        let of = |state, percent| share(PaneProgress { state, percent });
        assert!((of(ProgressState::Set, Some(42)) - 0.42).abs() < f32::EPSILON);
        assert!(of(ProgressState::Set, Some(0)).abs() < f32::EPSILON);
        assert!((of(ProgressState::Error, None) - 1.).abs() < f32::EPSILON);
        assert!((of(ProgressState::Pause, Some(60)) - 0.6).abs() < f32::EPSILON);
    }

    #[test]
    fn error_pause_and_running_reports_differ_in_color() {
        let inks = [ProgressState::Set, ProgressState::Error, ProgressState::Pause].map(fill);
        assert!(inks[0] != inks[1] && inks[1] != inks[2] && inks[0] != inks[2]);
        assert_eq!(fill(ProgressState::Indeterminate), inks[0]);
    }

    #[test]
    fn the_segment_enters_from_the_left_and_leaves_on_the_right() {
        assert!((segment_at(0.) + SEGMENT).abs() < f32::EPSILON);
        assert!((segment_at(1.) - 1.).abs() < 0.0001);
    }
}
