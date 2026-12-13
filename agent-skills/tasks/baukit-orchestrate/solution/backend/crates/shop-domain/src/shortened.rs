/// `name`, cut after `characters` characters.
#[must_use]
pub fn shortened(name: &str, characters: usize) -> String {
    name.chars().take(characters).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortened_counts_characters() {
        assert_eq!(shortened("öäü", 2), "öä");
        assert_eq!(shortened("a", 2), "a");
    }
}
