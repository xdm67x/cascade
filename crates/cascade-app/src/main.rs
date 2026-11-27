//! Cascade — local agentic development environment (Rust + GPUI).

mod agents_panel;
mod app;
mod board;
mod drawer;
mod forms;
#[allow(dead_code)] // consommé par l'intégration du drawer (ticket suivant)
mod markdown_editor;
mod widgets;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    application, init, open_window, px, size, AppContext as _, Bounds, SharedString,
    TitlebarOptions, WindowBounds, WindowOptions,
};

fn main() {
    let started = std::time::Instant::now();
    application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            init(cx);
            // Cascade is dark only: the design tokens and every widget assume it.
            Theme::change(ThemeMode::Dark, None, cx);

            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(1120.), px(720.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some(SharedString::from("Cascade")),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| app::Cascade::new(window, cx)),
            )
            .expect("failed to open the Cascade window");

            cx.activate(true);
            let home = cascade_core::config::AppPaths::resolve().home;
            eprintln!(
                "cascade {} · ready in {} ms · data {}",
                env!("CARGO_PKG_VERSION"),
                started.elapsed().as_millis(),
                home.display()
            );
        });
}
