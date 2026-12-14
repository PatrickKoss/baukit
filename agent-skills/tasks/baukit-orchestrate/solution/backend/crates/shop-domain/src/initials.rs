/// The first letter of each word of `name`, in upper case.
#[must_use]
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_take_one_letter_per_word() {
        assert_eq!(initials(" anna  öz "), "AÖ");
    }
}
