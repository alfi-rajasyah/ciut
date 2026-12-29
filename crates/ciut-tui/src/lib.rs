//! Ciut's terminal UI. All OpenTUI code stays in this crate, so the library can be replaced.

use opentui::prelude::*;

/// Runs the terminal UI until the user quits.
pub fn run() -> opentui::Result<()> {
    let app = App::new(AppOptions::default())?;
    build(&app);
    app.run()
}

/// Placeholder screen. The real main screen comes after the stage 0 prototype.
fn build(app: &App) {
    app.root()
        .justify(Justify::Center)
        .align_items(Align::Center);
    app.root().add(&Text::new(app, "Ciut"));
    app.root().add(&Text::new(app, "q quit"));
    app.on_key(|cx, key| {
        if key.matches("q") {
            cx.quit();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentui::testing::TestApp;

    #[test]
    fn renders_at_minimum_terminal_size() {
        let app = TestApp::new(80, 24);
        build(&app);
        app.render();
        let text = app.text();
        assert!(text.contains("Ciut"));
        assert!(text.contains("q quit"));
    }
}
