//! Exercise a real rebuild after adding language directories, without editing the checkout.
use std::{fs, path::Path, process::Command};

#[test]
fn discovers_new_catalogs_and_renders_them() {
    let core = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = core.parent().unwrap().parent().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("crates/victory-core");
    fs::create_dir_all(fixture.join("src")).unwrap();
    // Reuse the real build dependencies, lockfile, and compiler configuration.
    let mut manifest: toml::Table = fs::read_to_string(workspace.join("Cargo.toml"))
        .unwrap()
        .parse()
        .unwrap();
    manifest["workspace"].as_table_mut().unwrap().insert(
        "members".into(),
        toml::Value::Array(vec!["crates/victory-core".into()]),
    );
    fs::write(
        temp.path().join("Cargo.toml"),
        toml::to_string(&manifest).unwrap(),
    )
    .unwrap();
    fs::copy(workspace.join("Cargo.lock"), temp.path().join("Cargo.lock")).unwrap();
    for file in ["Cargo.toml", "build.rs", "src/i18n.rs"] {
        fs::copy(core.join(file), fixture.join(file)).unwrap();
    }
    fs::write(fixture.join("src/lib.rs"), "pub mod i18n;").unwrap();
    fs::write(
        fixture.join("src/main.rs"),
        include_str!("fixtures/locale_probe.rs"),
    )
    .unwrap();
    for tag in ["en", "zh-CN", "pl", "pl-PL"] {
        let dir = fixture.join("locales").join(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("locale.toml"), format!("name = {tag:?}")).unwrap();
    }
    let locales = fixture.join("locales");
    fs::write(
        locales.join("pl/locale.toml"),
        "name = 'Polski'\noverlay_fonts = ['latin-ext.ttf', 'latin.ttf']\n",
    )
    .unwrap();
    fs::write(
        locales.join("en/probe.toml"),
        r#"
[text]
"probe.start" = "Start"
"probe.stop" = "Stop"
[format]
"probe.time" = "Time {}"
[context.weather]
Clear = "Clear"
[plural."probe.parts"]
one = "{count} part ({job})"
other = "{count} parts ({job})"
"#,
    )
    .unwrap();
    fs::write(
        locales.join("pl/probe.toml"),
        r#"
[text]
"probe.start" = "Startuj"
[format]
"probe.time" = "Czas {}"
[context.weather]
Clear = "Pogodnie"
[plural."probe.parts"]
one = "{count} element ({job})"
few = "{count} elementy ({job})"
many = "{job}: {count} elementów"
other = "{count} elementu ({job})"
"#,
    )
    .unwrap();
    let mut probe = Command::new(env!("CARGO"));
    probe
        .args(["run", "--quiet", "--offline", "-p", "victory-core"])
        .current_dir(temp.path())
        .env("LOCALAPPDATA", temp.path().join("preferences"))
        .env(
            "CARGO_TARGET_DIR",
            workspace.join("target/locale-pack-test"),
        );
    let result = probe.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::write(
        locales.join("pl/locale.toml"),
        "name = 'Polski'\noverlay_fonts = ['../outside.ttf']\n",
    )
    .unwrap();
    let invalid = probe.output().unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid overlay font file name"));
}

#[test]
fn shipped_file_counts_follow_the_selected_language() {
    use victory_core::{
        i18n::{Language, with_language},
        plural_format,
    };
    for (language, expected) in [
        (
            Language::English,
            ["4 KB · 0 files", "4 KB · 1 file", "4 KB · 2 files"],
        ),
        (
            Language::SimplifiedChinese,
            ["4 KB · 0 个文件", "4 KB · 1 个文件", "4 KB · 2 个文件"],
        ),
    ] {
        with_language(language, || {
            for (count, label) in expected.into_iter().enumerate() {
                assert_eq!(
                    plural_format!("launcher.profile.files", count, size = "4 KB"),
                    label
                );
            }
        });
    }
}
