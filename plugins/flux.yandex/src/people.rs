//! A person as the windows draw them: the initials on a color of their own.

use flux_plugin_api::host::ui::AvatarSpec;

/// The colors of the pictures without a photo.
const COLORS: u32 = 7;

/// The picture of `name`: the first letters of its first two words; the same color every time.
pub fn picture(name: &str) -> AvatarSpec {
    let sum = name.chars().fold(0u32, |sum, letter| {
        sum.wrapping_mul(31).wrapping_add(letter as u32)
    });
    AvatarSpec::initials(&initials(name), (sum % COLORS) as u8)
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().find(|letter| letter.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_letters_of_two_words() {
        assert_eq!(initials("Егор Агеев"), "ЕА");
        assert_eq!(initials("anna.smirnova"), "A");
        assert_eq!(initials("  (Мария)  де ла Круз"), "МД");
        assert_eq!(initials(""), "");
        assert_eq!(picture("Егор Агеев"), picture("Егор Агеев"));
    }
}
