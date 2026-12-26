//! Parts the app and the approval helper share.

use nsh_base::{Theme, button, theme};
use nsh_core::prelude::*;

/// A component mounted with sloosh's theme.
pub fn root<C: Component>() -> nsh_core::element::Root
where
    C::Props: Default,
{
    let theme = Theme::from_json(include_str!("theme.json")).expect("theme.json is a theme");
    nsh_core::element::Root::of::<C>().tokens(theme.into_tokens())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Emphasis {
    Solid,
    Outline,
    Ghost,
}

/// Line icons from the app prototype, drawn in the text color.
pub mod icons {
    pub const LOCK: &str = r#"<rect x="3.5" y="7" width="9" height="6.5" rx="1.5"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/>"#;
    pub const FINGER: &str = r#"<g transform="translate(-.15 -1)"><path d="M5 13c-.7-1.3-1-2.8-1-4.5a4 4 0 0 1 8 0"/><path d="M8 8.5c0 2 .4 3.6 1.2 5"/><path d="M6 8.5a2 2 0 0 1 4 0c0 1.5.3 2.8.8 4"/><path d="M12 10.5c0 .8.1 1.5.3 2.2"/></g>"#;
    pub const SERVER: &str = r#"<rect x="2.5" y="2.5" width="11" height="4.5" rx="1"/><rect x="2.5" y="9" width="11" height="4.5" rx="1"/><path d="M5 4.75h.01M5 11.25h.01"/>"#;
    pub const CHECK: &str = r#"<path d="m3.5 8.5 3 3 6-7"/>"#;
    pub const ALERT: &str = r#"<g transform="translate(0 .25)"><path d="M8 2.5 14 13H2Z"/><path d="M8 6.5v3M8 11.3v.2"/></g>"#;
}

/// One of [`icons`], `size` points square.
pub fn icon(paths: &'static str, size: f32) -> impl IntoElement {
    let markup = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>"#
    );
    svg(nsh_core::element::ImageSrc::svg_markup(&markup))
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
}

pub fn action(
    label: impl Fn() -> &'static str + 'static,
    emphasis: Emphasis,
    disabled: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    icon_action(
        None,
        move || label().to_owned(),
        emphasis,
        disabled,
        on_press,
    )
}

/// A button with a leading icon, as the prototype's main actions have.
pub fn icon_action(
    leading: Option<&'static str>,
    label: impl Fn() -> String + 'static,
    emphasis: Emphasis,
    disabled: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let ink = move || match emphasis {
        Emphasis::Solid => theme().primary_foreground,
        Emphasis::Outline => theme().foreground,
        Emphasis::Ghost => theme().muted_foreground,
    };
    button()
        .disabled(disabled)
        .on_press(on_press)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .h(px(32.0))
        // A ghost label lines up with the content edge above it. An icon's
        // box already has room around its ink, so that side gets less.
        .pl(px(match (emphasis, leading) {
            (Emphasis::Ghost, _) => 0.0,
            (_, Some(_)) => 10.0,
            _ => 12.0,
        }))
        .pr(px(if emphasis == Emphasis::Ghost {
            0.0
        } else {
            12.0
        }))
        .rounded(move || Length::from(theme().radius))
        .when(emphasis == Emphasis::Outline, |s| {
            s.border_1().border_color(move || theme().border)
        })
        .when(emphasis == Emphasis::Solid, |s| {
            s.bg(move || theme().primary)
        })
        .hover(|s| s.opacity(0.85))
        .active(|s| s.opacity(0.7))
        .disabled_style(|s| s.opacity(0.4))
        .text_color(ink)
        .when_some(leading, |s, paths| s.child(icon(paths, 16.0)))
        .child(
            text(label)
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .tabular_nums()
                .text_color(ink),
        )
}
