use std::{collections::HashMap, sync::Arc};

const ENGLISH: &str = include_str!("../assets/i18n/en.json");
const RUSSIAN: &str = include_str!("../assets/i18n/ru.json");

#[derive(Clone)]
pub struct TranslationCatalog {
    languages: Arc<HashMap<String, HashMap<String, String>>>,
}

impl TranslationCatalog {
    pub fn load() -> Self {
        let mut languages = HashMap::new();
        languages.insert("en".to_owned(), parse_language(ENGLISH));
        languages.insert("ru".to_owned(), parse_language(RUSSIAN));
        Self {
            languages: Arc::new(languages),
        }
    }

    pub fn text<'a>(&'a self, language: &str, key: &'a str) -> &'a str {
        self.languages
            .get(language)
            .and_then(|entries| entries.get(key))
            .or_else(|| {
                self.languages
                    .get("en")
                    .and_then(|entries| entries.get(key))
            })
            .map(String::as_str)
            .unwrap_or(key)
    }
}

fn parse_language(source: &str) -> HashMap<String, String> {
    serde_json::from_str(source).expect("embedded translation must be valid JSON")
}

pub fn system_language() -> &'static str {
    let locale = std::env::var("LC_ALL")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var("LC_MESSAGES").ok())
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if locale.starts_with("ru") { "ru" } else { "en" }
}
