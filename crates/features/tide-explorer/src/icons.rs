//! Nerd Font file and folder icons for the explorer tree.
//!
//! Requires a [Nerd Font](https://www.nerdfonts.com/) to render; with any
//! other font these private-use-area glyphs show as placeholder boxes.
//!
//! Two glyph sets are used:
//!
//! * Devicons from the Nerd Fonts v3.5.1 patcher (`i_dev.sh`). Every
//!   `DEV_*` codepoint below was transcribed from the actual character in
//!   that file (assignments run sequentially from U+E700, 601 icons).
//!   Anchors cross-checked against the integrator's verified values:
//!   `git` U+E702, `python` U+E73C, `markdown` U+E73E, `rust` U+E7A8,
//!   `docker` U+E7B0, `react` U+E7BA. Note `dev-c` is an alias of
//!   `dev-c_lang` in that file, sharing U+E771.
//! * Font Awesome 4.7 legacy range (present in all Nerd Fonts), used for
//!   folders and generic file kinds.

use std::path::Path;

/// Font Awesome 4.7 `folder` (nf-fa-folder).
pub const FA_FOLDER: char = '\u{F07B}';
/// Font Awesome 4.7 `folder-open` (nf-fa-folder-open).
pub const FA_FOLDER_OPEN: char = '\u{F07C}';
/// Font Awesome 4.7 `file` (nf-fa-file).
pub const FA_FILE: char = '\u{F15B}';
/// Font Awesome 4.7 `file-text` (nf-fa-file-text).
pub const FA_FILE_TEXT: char = '\u{F15C}';
/// Font Awesome 4.7 `file-code-o` (nf-fa-file-code-o).
pub const FA_FILE_CODE_O: char = '\u{F1C9}';
/// Font Awesome 4.7 `file-image-o` (nf-fa-file-image-o).
pub const FA_FILE_IMAGE_O: char = '\u{F1C5}';
/// Font Awesome 4.7 `file-pdf-o` (nf-fa-file-pdf-o).
pub const FA_FILE_PDF_O: char = '\u{F1C1}';
/// Font Awesome 4.7 `file-archive-o` (nf-fa-file-archive-o).
pub const FA_FILE_ARCHIVE_O: char = '\u{F1C6}';
/// Font Awesome 4.7 `file-audio-o` (nf-fa-file-audio-o).
pub const FA_FILE_AUDIO_O: char = '\u{F1C7}';
/// Font Awesome 4.7 `file-video-o` (nf-fa-file-video-o).
pub const FA_FILE_VIDEO_O: char = '\u{F1C8}';
/// Font Awesome 4.7 `book` (nf-fa-book).
pub const FA_BOOK: char = '\u{F02D}';
/// Font Awesome 4.7 `cog` (nf-fa-cog).
pub const FA_COG: char = '\u{F013}';
/// Font Awesome 4.7 `lock` (nf-fa-lock).
pub const FA_LOCK: char = '\u{F023}';
/// Font Awesome 4.7 `database` (nf-fa-database).
pub const FA_DATABASE: char = '\u{F1C0}';

/// Devicon `git` (nf-dev-git).
pub const DEV_GIT: char = '\u{E702}';
/// Devicon `python` (nf-dev-python).
pub const DEV_PYTHON: char = '\u{E73C}';
/// Devicon `markdown` (nf-dev-markdown).
pub const DEV_MARKDOWN: char = '\u{E73E}';
/// Devicon `rust` (nf-dev-rust).
pub const DEV_RUST: char = '\u{E7A8}';
/// Devicon `docker` (nf-dev-docker).
pub const DEV_DOCKER: char = '\u{E7B0}';
/// Devicon `react` (nf-dev-react).
pub const DEV_REACT: char = '\u{E7BA}';
/// Devicon `go` (nf-dev-go).
pub const DEV_GO: char = '\u{E724}';
/// Devicon `javascript` (nf-dev-javascript).
pub const DEV_JAVASCRIPT: char = '\u{E781}';
/// Devicon `typescript` (nf-dev-typescript).
pub const DEV_TYPESCRIPT: char = '\u{E8CA}';
/// Devicon `html5` (nf-dev-html5).
pub const DEV_HTML5: char = '\u{E736}';
/// Devicon `css3` (nf-dev-css3).
pub const DEV_CSS3: char = '\u{E749}';
/// Devicon `sass` (nf-dev-sass).
pub const DEV_SASS: char = '\u{E74B}';
/// Devicon `json` (nf-dev-json).
pub const DEV_JSON: char = '\u{E80B}';
/// Devicon `yaml` (nf-dev-yaml).
pub const DEV_YAML: char = '\u{E8EB}';
/// Devicon `c` (nf-dev-c, alias of `nf-dev-c_lang` in Nerd Fonts v3.5.1).
pub const DEV_C: char = '\u{E771}';
/// Devicon `cplusplus` (nf-dev-cplusplus).
pub const DEV_CPLUSPLUS: char = '\u{E7A3}';
/// Devicon `java` (nf-dev-java).
pub const DEV_JAVA: char = '\u{E738}';
/// Devicon `kotlin` (nf-dev-kotlin).
pub const DEV_KOTLIN: char = '\u{E81B}';
/// Devicon `ruby` (nf-dev-ruby).
pub const DEV_RUBY: char = '\u{E739}';
/// Devicon `php` (nf-dev-php).
pub const DEV_PHP: char = '\u{E73D}';
/// Devicon `bash` (nf-dev-bash).
pub const DEV_BASH: char = '\u{E760}';

/// Icon for a directory: closed folder, or open folder when `expanded`
/// (the caller supplies this, e.g. from `ExpansionState::is_expanded`).
#[must_use]
pub fn folder_icon(expanded: bool) -> char {
    if expanded { FA_FOLDER_OPEN } else { FA_FOLDER }
}

/// Icon for a file at `path`.
///
/// Special filenames win over the extension (matched case-insensitively):
/// `Cargo.toml`/`Cargo.lock`, Docker/compose files, git dotfiles,
/// `Makefile`/`GNUmakefile`, `LICENSE`/`LICENCE` with any suffix, and
/// any name starting with `readme`. Otherwise the lowercased extension
/// decides; dotfiles and extension-less names with no special case fall
/// through to the default [`FA_FILE`].
#[must_use]
pub fn file_icon(path: &Path) -> char {
    let Some(file_name) = path.file_name() else {
        return FA_FILE;
    };
    let name = file_name.to_string_lossy().to_lowercase();

    match name.as_str() {
        "cargo.toml" | "cargo.lock" => return DEV_RUST,
        "dockerfile"
        | "docker-compose.yml"
        | "docker-compose.yaml"
        | "compose.yml"
        | "compose.yaml" => return DEV_DOCKER,
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" => return DEV_GIT,
        "makefile" | "gnumakefile" => return FA_COG,
        _ => {}
    }
    if is_license_name(&name) {
        return FA_BOOK;
    }
    if name.starts_with("readme") {
        return DEV_MARKDOWN;
    }

    let Some(extension) = path.extension() else {
        return FA_FILE;
    };
    let extension = extension.to_string_lossy().to_lowercase();
    match extension.as_str() {
        // Devicons.
        "md" | "markdown" | "mdown" | "mkd" => DEV_MARKDOWN,
        "rs" => DEV_RUST,
        "py" | "pyi" => DEV_PYTHON,
        "go" => DEV_GO,
        "js" | "mjs" | "cjs" => DEV_JAVASCRIPT,
        "ts" => DEV_TYPESCRIPT,
        "jsx" | "tsx" => DEV_REACT,
        "html" | "htm" => DEV_HTML5,
        "css" => DEV_CSS3,
        "scss" | "sass" => DEV_SASS,
        "json" => DEV_JSON,
        "yaml" | "yml" => DEV_YAML,
        "c" | "h" => DEV_C,
        "cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" => DEV_CPLUSPLUS,
        "java" => DEV_JAVA,
        "kt" | "kts" => DEV_KOTLIN,
        "rb" => DEV_RUBY,
        "php" => DEV_PHP,
        "sh" | "bash" | "zsh" => DEV_BASH,
        // Font Awesome.
        "toml" | "ini" | "cfg" | "conf" => FA_COG,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "avif" => FA_FILE_IMAGE_O,
        "pdf" => FA_FILE_PDF_O,
        "zip" | "tar" | "gz" | "bz2" | "xz" | "lz4" | "zst" | "7z" | "rar" => FA_FILE_ARCHIVE_O,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => FA_FILE_AUDIO_O,
        "mp4" | "mkv" | "webm" | "mov" | "avi" => FA_FILE_VIDEO_O,
        "txt" | "text" | "log" | "org" => FA_FILE_TEXT,
        "lock" => FA_LOCK,
        "db" | "sqlite" | "sql" => FA_DATABASE,
        // Generic code.
        "swift" | "scala" | "hs" | "lhs" | "lua" | "pl" | "pm" | "r" | "jl" | "vim" | "el"
        | "lisp" | "clj" | "cljs" | "ex" | "exs" | "erl" | "hrl" | "d" | "nim" | "zig"
        | "gleam" | "astro" | "vue" | "svelte" => FA_FILE_CODE_O,
        _ => FA_FILE,
    }
}

/// Whether a lowercased file name is `license`/`licence` with no suffix,
/// or with a `.`/`-`/`_` suffix such as `license.md` or `LICENSE-MIT`.
fn is_license_name(lower: &str) -> bool {
    for stem in ["license", "licence"] {
        if lower == stem {
            return true;
        }
        if let Some(rest) = lower.strip_prefix(stem)
            && matches!(rest.chars().next(), Some('.' | '-' | '_'))
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(name: &str) -> char {
        file_icon(Path::new(name))
    }

    #[test]
    fn folder_open_differs_from_closed_exact_chars() {
        assert_eq!(folder_icon(false), '\u{F07B}');
        assert_eq!(folder_icon(true), '\u{F07C}');
        assert_ne!(folder_icon(false), folder_icon(true));
    }

    #[test]
    fn markdown_extension_is_case_insensitive() {
        assert_eq!(icon("guide.md"), DEV_MARKDOWN);
        assert_eq!(icon("guide.md"), '\u{E73E}');
        assert_eq!(icon("guide.MD"), DEV_MARKDOWN);
        assert_eq!(icon("guide.MarkDown"), DEV_MARKDOWN);
    }

    #[test]
    fn rust_extension_and_cargo_specials() {
        assert_eq!(icon("main.rs"), DEV_RUST);
        assert_eq!(icon("main.rs"), '\u{E7A8}');
        // Cargo.toml wins over the generic toml=cog rule.
        assert_eq!(icon("Cargo.toml"), DEV_RUST);
        assert_ne!(icon("Cargo.toml"), FA_COG);
        // Cargo.lock wins over the generic *.lock=lock rule.
        assert_eq!(icon("Cargo.lock"), DEV_RUST);
        assert_eq!(icon("other.toml"), FA_COG);
    }

    #[test]
    fn git_dotfiles() {
        assert_eq!(icon(".gitignore"), DEV_GIT);
        assert_eq!(icon(".gitignore"), '\u{E702}');
        assert_eq!(icon(".gitattributes"), DEV_GIT);
        assert_eq!(icon(".gitmodules"), DEV_GIT);
        assert_eq!(icon(".gitkeep"), DEV_GIT);
    }

    #[test]
    fn license_and_makefile_and_readme_specials() {
        assert_eq!(icon("LICENSE"), FA_BOOK);
        assert_eq!(icon("LICENSE.md"), FA_BOOK);
        assert_eq!(icon("LICENSE-MIT"), FA_BOOK);
        assert_eq!(icon("LICENCE"), FA_BOOK);
        assert_eq!(icon("Makefile"), FA_COG);
        assert_eq!(icon("makefile"), FA_COG);
        assert_eq!(icon("GNUmakefile"), FA_COG);
        assert_eq!(icon("README"), DEV_MARKDOWN);
        assert_eq!(icon("readme.txt"), DEV_MARKDOWN);
    }

    #[test]
    fn docker_specials() {
        assert_eq!(icon("Dockerfile"), DEV_DOCKER);
        assert_eq!(icon("Dockerfile"), '\u{E7B0}');
        assert_eq!(icon("docker-compose.yml"), DEV_DOCKER);
        assert_eq!(icon("docker-compose.yaml"), DEV_DOCKER);
        assert_eq!(icon("compose.yml"), DEV_DOCKER);
        assert_eq!(icon("compose.yaml"), DEV_DOCKER);
    }

    #[test]
    fn common_extensions() {
        assert_eq!(icon("photo.png"), FA_FILE_IMAGE_O);
        assert_eq!(icon("document.pdf"), FA_FILE_PDF_O);
        assert_eq!(icon("document.pdf"), '\u{F1C1}');
        // Extension is `gz`, not `tar`.
        assert_eq!(icon("archive.tar.gz"), FA_FILE_ARCHIVE_O);
        assert_eq!(icon("notes.txt"), FA_FILE_TEXT);
        assert_eq!(icon("song.mp3"), FA_FILE_AUDIO_O);
        assert_eq!(icon("clip.mp4"), FA_FILE_VIDEO_O);
        assert_eq!(icon("data.db"), FA_DATABASE);
        assert_eq!(icon("poetry.lock"), FA_LOCK);
        assert_eq!(icon("main.swift"), FA_FILE_CODE_O);
        assert_eq!(icon("script.py"), DEV_PYTHON);
        assert_eq!(icon("script.PY"), DEV_PYTHON);
        assert_eq!(icon("app.tsx"), DEV_REACT);
        assert_eq!(icon("app.tsx"), '\u{E7BA}');
        assert_eq!(icon("run.sh"), DEV_BASH);
        assert_eq!(icon("index.html"), DEV_HTML5);
        assert_eq!(icon("main.c"), DEV_C);
        assert_eq!(icon("main.cpp"), DEV_CPLUSPLUS);
    }

    #[test]
    fn unknown_and_extensionless_default() {
        assert_eq!(icon("blob.qqq"), FA_FILE);
        assert_eq!(icon("blob.qqq"), '\u{F15B}');
        assert_eq!(icon("noext"), FA_FILE);
        assert_eq!(icon(".hidden"), FA_FILE);
    }

    #[test]
    fn relative_names_without_directory_work() {
        assert_eq!(file_icon(Path::new("x.md")), DEV_MARKDOWN);
        assert_eq!(file_icon(Path::new("src/main.rs")), DEV_RUST);
        assert_eq!(file_icon(Path::new("Cargo.toml")), DEV_RUST);
    }
}
