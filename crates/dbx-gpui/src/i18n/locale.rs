//! Supported locales and system-language detection.
//!
//! Mirrors `apps/desktop/src/i18n/index.ts` (`supportedLocales`,
//! `normalizeLocale`, `localeFromLanguageTag`, `detectLocaleFromLanguages`).

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Locale {
    Az,
    En,
    Es,
    It,
    Ja,
    Ko,
    PtBr,
    Tr,
    ZhCn,
    ZhTw,
}

impl Locale {
    /// Same order as `supportedLocales` in `index.ts`.
    pub const ALL: [Locale; 10] = [
        Locale::Az,
        Locale::En,
        Locale::Es,
        Locale::It,
        Locale::Ja,
        Locale::Ko,
        Locale::PtBr,
        Locale::Tr,
        Locale::ZhCn,
        Locale::ZhTw,
    ];

    pub const DEFAULT: Locale = Locale::En;

    pub fn code(self) -> &'static str {
        match self {
            Locale::Az => "az",
            Locale::En => "en",
            Locale::Es => "es",
            Locale::It => "it",
            Locale::Ja => "ja",
            Locale::Ko => "ko",
            Locale::PtBr => "pt-BR",
            Locale::Tr => "tr",
            Locale::ZhCn => "zh-CN",
            Locale::ZhTw => "zh-TW",
        }
    }

    /// Exact (case-sensitive) code match, like `normalizeLocale`.
    pub fn from_code(code: &str) -> Option<Locale> {
        Self::ALL.into_iter().find(|l| l.code() == code)
    }

    /// Port of `localeFromLanguageTag`.
    pub fn from_language_tag(tag: &str) -> Option<Locale> {
        if tag.is_empty() {
            return None;
        }
        let n = tag.replacen('_', "-", 1).to_lowercase();
        let is = |p: &str| n == p || n.starts_with(&format!("{p}-"));
        if is("zh") {
            if n.contains("hant") || n.starts_with("zh-tw") || n.starts_with("zh-hk") || n.starts_with("zh-mo") {
                return Some(Locale::ZhTw);
            }
            return Some(Locale::ZhCn);
        }
        [
            ("az", Locale::Az),
            ("en", Locale::En),
            ("es", Locale::Es),
            ("it", Locale::It),
            ("ja", Locale::Ja),
            ("ko", Locale::Ko),
            ("pt", Locale::PtBr),
            ("tr", Locale::Tr),
        ]
        .into_iter()
        .find(|(p, _)| is(p))
        .map(|(_, l)| l)
    }

    /// The embedded flattened table for this locale.
    pub(crate) fn table_json(self) -> &'static str {
        match self {
            Locale::Az => include_str!("../../locales/az.json"),
            Locale::En => include_str!("../../locales/en.json"),
            Locale::Es => include_str!("../../locales/es.json"),
            Locale::It => include_str!("../../locales/it.json"),
            Locale::Ja => include_str!("../../locales/ja.json"),
            Locale::Ko => include_str!("../../locales/ko.json"),
            Locale::PtBr => include_str!("../../locales/pt-BR.json"),
            Locale::Tr => include_str!("../../locales/tr.json"),
            Locale::ZhCn => include_str!("../../locales/zh-CN.json"),
            Locale::ZhTw => include_str!("../../locales/zh-TW.json"),
        }
    }
}

/// Port of `detectLocaleFromLanguages`; pass `sys_locale::get_locales()`.
pub fn detect_locale(languages: &[String]) -> Locale {
    languages
        .iter()
        .find_map(|l| Locale::from_code(l).or_else(|| Locale::from_language_tag(l)))
        .unwrap_or(Locale::DEFAULT)
}
