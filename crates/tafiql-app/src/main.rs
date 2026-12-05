//! tafiql's GPUI shell: a localized window whose theme follows the system
//! appearance (dark default). The left panel holds Connection Profiles and
//! the live connection; database work runs on a background tokio runtime
//! bridged into gpui (ADR 0002).

mod cell_viewer;
mod i18n;
mod message;
mod profile_panel;
mod query_panel;
mod result_grid;
mod status_bar;
mod text_input;
mod theme;

use gpui::{
    actions, div, prelude::*, px, size, App, Application, Bounds, Context, Entity, FontWeight,
    KeyBinding, TitlebarOptions, Window, WindowBounds, WindowOptions,
};

use i18n::{I18n, UiLanguage};
use profile_panel::ProfilePanel;
use query_panel::QueryPanel;
use theme::Theme;

actions!(workspace, [FocusNext, FocusPrevious]);

fn main() {
    Application::new().run(|cx: &mut App| {
        cx.set_global(I18n::new(UiLanguage::English));
        gpui_tokio_bridge::init(cx);
        text_input::bind_keys(cx);
        query_panel::bind_keys(cx);
        result_grid::bind_keys(cx);
        cell_viewer::bind_keys(cx);
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, None),
            KeyBinding::new("shift-tab", FocusPrevious, None),
        ]);

        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("tafiql".into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1200.), px(760.)),
                cx,
            ))),
            ..Default::default()
        };

        cx.open_window(options, |window, cx| {
            let workspace = cx.new(Workspace::new);
            window
                .observe_window_appearance({
                    let workspace = workspace.downgrade();
                    move |_, cx| {
                        // The theme is derived from window.appearance() on
                        // every render; this only triggers the redraw.
                        workspace.update(cx, |_, cx| cx.notify()).ok();
                    }
                })
                .detach();
            let focus = workspace.read(cx).profiles.read(cx).initial_focus(cx);
            window.focus(&focus);
            workspace
        })
        .unwrap();

        cx.activate(true);
    });
}

/// The root view: header on top, Connection Profiles on the left, the
/// editor and its results on the right.
struct Workspace {
    profiles: Entity<ProfilePanel>,
    query: Entity<QueryPanel>,
}

impl Workspace {
    fn new(cx: &mut Context<Self>) -> Self {
        let profiles = cx.new(ProfilePanel::new);
        let query = cx.new(|cx| QueryPanel::new(profiles.clone(), cx));
        // The status bar reflects both panels.
        cx.observe(&profiles, |_, _, cx| cx.notify()).detach();
        cx.observe(&query, |_, _, cx| cx.notify()).detach();
        Self { profiles, query }
    }

    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, _: &mut Context<Self>) {
        window.focus_next();
    }

    fn focus_previous(&mut self, _: &FocusPrevious, window: &mut Window, _: &mut Context<Self>) {
        window.focus_prev();
    }

    /// The header: title + subtitle on the left, language toggle on the right.
    fn render_header(&self, i18n: &I18n, theme: &Theme) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.border)
            .px_4()
            .py_2()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(i18n.tr("app-title")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(i18n.tr("shell-subtitle")),
                    ),
            )
            .child(
                div()
                    .id("language-toggle")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(theme.accent)
                    .text_color(theme.accent_foreground)
                    .text_size(px(12.))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.9))
                    .on_click(|_, _, cx| {
                        cx.global_mut::<I18n>().toggle_language();
                        cx.refresh_windows();
                    })
                    .child(i18n.tr("language-toggle")),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The palette follows the system appearance; dark is the default
        // (user story 34).
        let theme = Theme::from_appearance(window.appearance());
        let i18n = cx.global::<I18n>().clone();

        div()
            .flex()
            .flex_col()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_previous))
            .child(self.render_header(&i18n, &theme))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .w(px(320.))
                            .flex_none()
                            .border_r_1()
                            .border_color(theme.border)
                            .child(self.profiles.clone()),
                    )
                    .child(div().flex_1().min_w_0().child(self.query.clone())),
            )
            .child(status_bar::render(
                self.profiles.read(cx).status(),
                self.query.read(cx).status(cx),
                &i18n,
                &theme,
            ))
            // The Cell Viewer covers the whole window.
            .children(self.query.read(cx).viewer())
    }
}
