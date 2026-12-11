//! Correcteur système à la demande.

fn checked_word(word: &str) -> Option<&str> {
    let word = word.trim();
    ((2..=64).contains(&word.chars().count())
        && !word.contains(['@', '/', ':', '\0'])
        && word.chars().any(char::is_alphabetic))
    .then_some(word)
}

/// Renvoie les corrections du système si le mot est mal orthographié.
pub fn spellcheck_word(word: &str, max_suggestions: usize) -> Option<Vec<String>> {
    let word = checked_word(word)?;
    #[cfg(target_os = "macos")]
    {
        crate::macos::spellcheck_word(word, max_suggestions)
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows::spellcheck_word(word, max_suggestions)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (word, max_suggestions);
        None
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn push_suggestion(suggestions: &mut Vec<String>, candidate: String, word: &str) {
    let key = candidate.to_lowercase();
    if !key.trim().is_empty()
        && candidate != word
        && !suggestions
            .iter()
            .any(|suggestion| suggestion.to_lowercase() == key)
    {
        suggestions.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_ineligible_words() {
        for word in [
            "",
            "  ",
            "a",
            "1234",
            "https://example.com",
            "user@example.com",
            "📚💡",
            &"é".repeat(65),
        ] {
            assert_eq!(checked_word(word), None, "{word}");
            assert_eq!(spellcheck_word(word, 5), None, "{word}");
        }
        assert_eq!(checked_word("  été  "), Some("été"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requiert un accès au service d’orthographe XPC de macOS"]
    fn macos_corrects_french_words() {
        let guesses = spellcheck_word("bonjouur", 5).expect("faute détectée par macOS");
        assert!(
            guesses
                .iter()
                .any(|guess| guess.eq_ignore_ascii_case("bonjour")),
            "{guesses:?}"
        );
        assert!(guesses.len() <= 5);
        assert_eq!(spellcheck_word("bonjour", 5), None);
        assert_eq!(spellcheck_word("hello", 5), None);
    }
}
