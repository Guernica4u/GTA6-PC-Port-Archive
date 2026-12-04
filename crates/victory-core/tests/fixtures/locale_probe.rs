use victory_core::{i18n::*, plural_format, ui_format};

fn main() {
    let polish = Language::from_tag("pl_PL.UTF-8").unwrap();
    assert_eq!(Language::ALL.len(), 4);
    assert_eq!(polish.tag(), "pl-PL");
    assert_eq!(
        Language::from_tag("pl").unwrap().overlay_fonts(),
        &["latin-ext.ttf", "latin.ttf"]
    );
    assert!(Language::English.overlay_fonts().is_empty());
    assert_eq!(polish.windows_font(), "Segoe UI");
    let render = |n: usize| plural_format!("probe.parts", n, job = "A");
    let event = Message::new(|| render(1));
    with_language(polish, || {
        assert_eq!(tr("probe.start"), "Startuj");
        assert_eq!(tr("Start"), "Start");
        assert_eq!(tr("probe.stop"), "Stop");
        assert_eq!(tr_in("weather", "Clear"), "Pogodnie");
        assert_eq!(tr_in("vehicle", "Clear"), "Clear");
        assert_eq!(ui_format!("probe.time", 2), "Czas 2");
        assert_eq!(event.as_str(), "1 element (A)");
        assert_eq!(render(2), "2 elementy (A)");
        assert_eq!(render(12), "A: 12 elementów");
        assert_eq!(render(22), "22 elementy (A)");
    });
    // With no translated group, select the fallback catalog's grammatical forms.
    assert_eq!(event.in_language(Language::SimplifiedChinese), "1 part (A)");
    set_language(polish).unwrap();
    assert_eq!(reload_language(), polish);
}
