//! The words of a search that carry a meaning.

/// A question can hold a whole pasted log: so many different words are enough.
const SEARCH_MAX: usize = 50;

fn is_filler(w: &str) -> bool {
    const FILLER: &str = " the and for you your our that this what when where which who how why did does was were are have has had with about from \
        into then than them they she him her his its last week month year day today yesterday time earlier before remember recall chat chats \
        talk talked said say tell told made make get got can could would should please any some all we me my is it in on of to do so an at be or if \
        as by no not but there here just also ";
    w.chars().count() < 2 || FILLER.contains(&format!(" {} ", w))
}

/// The different words worth searching for, in lower case. Letters and digits only, so FTS5 cannot take one for its syntax.
pub(super) fn search_words(q: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for w in q.split(|c: char| !c.is_alphanumeric()).map(str::to_lowercase).filter(|w| !is_filler(w)) {
        if !v.contains(&w) {
            v.push(w);
            if v.len() == SEARCH_MAX {
                break;
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_words_with_a_meaning_are_searched() {
        assert_eq!(search_words("What did we do about the STM32, the \"stm32\" (I2C) last week?"), ["stm32", "i2c"]);
        assert_eq!(search_words("motor* OR NEAR(x yz) user_text:pin -\"a"), ["motor", "near", "yz", "user", "text", "pin"]);
        assert!(search_words("the, and… ?").is_empty());
        assert_eq!(search_words(&(0..90).map(|i| format!("w{} ", i)).collect::<String>()).len(), SEARCH_MAX);
    }
}
