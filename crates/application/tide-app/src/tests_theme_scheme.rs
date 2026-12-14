//! Theme-name → layout colour-scheme tests: the scheme cached on
//! the app when its config is applied (`App::new` seeds it from the
//! default config, `with_config` re-derives it) from `config.theme`
//! via `tide_theme::Theme::by_name` + `Theme::is_light`, and handed
//! to layout at both `refresh` sites for `<picture>` source
//! selection. The theme vocabulary exercised here is the built-in
//! one the composition root resolves (`"dark"` / `"default"` — the
//! only built-in); unknown names, including `"light"`, fall back
//! to dark, matching the rendered theme for such names.

use tide_buffer_crop::CropBuffer;
use tide_config_model::Config;
use tide_layout::ColorScheme;
use tide_markdown_pulldown::PulldownParser;

use crate::App;

fn make_app(source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        None,
        40,
        10,
    )
    .expect("app")
}

fn app_with_theme_name(name: &str) -> App<CropBuffer, PulldownParser> {
    let config = Config {
        theme: name.to_owned(),
        ..Default::default()
    };
    make_app("# hi\n").with_config(config)
}

#[test]
fn light_name_is_unknown_and_selects_dark_scheme() {
    // There is no light built-in: `"light"` is unknown to
    // `Theme::by_name`, so it falls back to dark like any other
    // unrecognised name, matching the rendered theme.
    let app = app_with_theme_name("light");
    assert_eq!(app.color_scheme_for_layout(), ColorScheme::Dark);
}

#[test]
fn light_name_spellings_fall_back_to_dark_scheme() {
    // Every casing/whitespace spelling of "light" is unknown and
    // falls back to dark.
    for name in ["Light", "LIGHT", " light "] {
        assert_eq!(
            app_with_theme_name(name).color_scheme_for_layout(),
            ColorScheme::Dark,
            "{name:?}"
        );
    }
}

#[test]
fn dark_and_default_names_select_dark_scheme() {
    for name in ["dark", "Dark", "default"] {
        assert_eq!(
            app_with_theme_name(name).color_scheme_for_layout(),
            ColorScheme::Dark,
            "{name:?}"
        );
    }
    // No `with_config` at all: `App::new` seeds the scheme from the
    // default config, whose theme is `"default"` -> dark.
    assert_eq!(
        make_app("# hi\n").color_scheme_for_layout(),
        ColorScheme::Dark
    );
}

#[test]
fn unknown_theme_name_falls_back_to_dark() {
    for name in ["solarized-dark", "no-such-theme", ""] {
        assert_eq!(
            app_with_theme_name(name).color_scheme_for_layout(),
            ColorScheme::Dark,
            "{name:?}"
        );
    }
}
