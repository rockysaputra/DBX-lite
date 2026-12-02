//! Native menu labels per locale. Mirrors the label tables in `src-tauri/src/lib.rs`
//! and the frontend supportInfoCopy translations in `apps/desktop/src/i18n/locales/*.ts`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocaleFamily {
    Azerbaijani,
    English,
    SimplifiedChinese,
    TraditionalChinese,
    Japanese,
    Korean,
    Spanish,
    Italian,
    Portuguese,
    Turkish,
}

// Mirrors the frontend language mapping in apps/desktop/src/i18n/index.ts
// (localeFromLanguageTag) so native menus agree with the UI language.
pub fn locale_family(locale: &str) -> LocaleFamily {
    let normalized = locale.replace('_', "-").to_ascii_lowercase();
    let is_language = |language: &str| normalized == language || normalized.starts_with(&format!("{language}-"));
    if is_language("zh") {
        if normalized.contains("hant")
            || normalized.starts_with("zh-tw")
            || normalized.starts_with("zh-hk")
            || normalized.starts_with("zh-mo")
        {
            LocaleFamily::TraditionalChinese
        } else {
            LocaleFamily::SimplifiedChinese
        }
    } else if is_language("ja") {
        LocaleFamily::Japanese
    } else if is_language("ko") {
        LocaleFamily::Korean
    } else if is_language("az") {
        LocaleFamily::Azerbaijani
    } else if is_language("es") {
        LocaleFamily::Spanish
    } else if is_language("tr") {
        LocaleFamily::Turkish
    } else if is_language("it") {
        LocaleFamily::Italian
    } else if is_language("pt") {
        LocaleFamily::Portuguese
    } else {
        LocaleFamily::English
    }
}

pub fn tray_menu_labels_for_locale(locale: &str) -> (&'static str, &'static str) {
    match locale_family(locale) {
        LocaleFamily::SimplifiedChinese => ("显示 DBX", "退出 DBX"),
        LocaleFamily::TraditionalChinese => ("顯示 DBX", "退出 DBX"),
        LocaleFamily::Japanese => ("DBXを表示", "DBXを終了"),
        LocaleFamily::Korean => ("DBX 표시", "DBX 종료"),
        LocaleFamily::Azerbaijani => ("DBX-i göstər", "DBX-dən çıx"),
        LocaleFamily::Spanish => ("Mostrar DBX", "Salir de DBX"),
        LocaleFamily::Italian => ("Mostra DBX", "Esci da DBX"),
        LocaleFamily::Turkish => ("DBX'i Göster", "DBX'ten Çık"),
        LocaleFamily::Portuguese => ("Mostrar DBX", "Sair do DBX"),
        LocaleFamily::English => ("Show DBX", "Quit DBX"),
    }
}

// Matches the frontend supportInfoCopy translations in apps/desktop/src/i18n/locales/*.ts.
pub fn app_menu_copy_support_info_label(locale: &str) -> &'static str {
    match locale_family(locale) {
        LocaleFamily::SimplifiedChinese => "复制支持信息",
        LocaleFamily::TraditionalChinese => "複製支援資訊",
        LocaleFamily::Japanese => "サポート情報をコピー",
        LocaleFamily::Korean => "지원 정보 복사",
        LocaleFamily::Azerbaijani => "Dəstək məlumatlarını kopyala",
        LocaleFamily::Spanish => "Copiar información",
        LocaleFamily::Italian => "Copia informazioni",
        LocaleFamily::Turkish => "Destek bilgilerini kopyala",
        LocaleFamily::Portuguese => "Copiar informações",
        LocaleFamily::English => "Copy Support Info",
    }
}

pub fn app_menu_quit_label(locale: &str, app_name: &str) -> String {
    match locale_family(locale) {
        LocaleFamily::SimplifiedChinese | LocaleFamily::TraditionalChinese => format!("退出 {app_name}"),
        LocaleFamily::Japanese => format!("{app_name}を終了"),
        LocaleFamily::Korean => format!("{app_name} 종료"),
        LocaleFamily::Azerbaijani => format!("{app_name}-dən çıx"),
        LocaleFamily::Spanish => format!("Salir de {app_name}"),
        LocaleFamily::Italian => format!("Esci da {app_name}"),
        LocaleFamily::Turkish => format!("{app_name} Uygulamasından Çık"),
        LocaleFamily::Portuguese => format!("Sair do {app_name}"),
        LocaleFamily::English => format!("Quit {app_name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels_follow_locale() {
        assert_eq!(app_menu_quit_label("ja", "DBX Lite"), "DBX Liteを終了");
        assert_eq!(app_menu_copy_support_info_label("zh-TW"), "複製支援資訊");
        assert_eq!(tray_menu_labels_for_locale("zh-Hant-HK"), ("顯示 DBX", "退出 DBX"));
        assert_eq!(locale_family("pt-BR"), LocaleFamily::Portuguese);
        assert_eq!(locale_family(""), LocaleFamily::English);
    }
}
