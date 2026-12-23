#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AscensionLevel {
    ToughEnemies = 8,
    DeadlyEnemies = 9,
}

#[must_use]
pub fn get_value_if_ascension(
    ascension: u8,
    level: AscensionLevel,
    asc_value: i32,
    base_value: i32,
) -> i32 {
    if ascension >= level as u8 {
        asc_value
    } else {
        base_value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tough_enemies_hp_scales_at_ascension_8() {
        let f = |asc| get_value_if_ascension(asc, AscensionLevel::ToughEnemies, 58, 55);
        assert_eq!(f(0), 55, "A0 uses the non-ascension fallback");
        assert_eq!(f(7), 55, "A7 is still below the ToughEnemies threshold");
        assert_eq!(f(8), 58, "A8 activates ToughEnemies");
        assert_eq!(f(10), 58, "A10 (>= 8) keeps the scaled value");
    }

    #[test]
    fn deadly_enemies_damage_scales_at_ascension_9() {
        let f = |asc| get_value_if_ascension(asc, AscensionLevel::DeadlyEnemies, 6, 4);
        assert_eq!(f(0), 4, "A0 uses the non-ascension fallback");
        assert_eq!(f(8), 4, "A8 is below the DeadlyEnemies threshold");
        assert_eq!(f(9), 6, "A9 activates DeadlyEnemies");
        assert_eq!(f(10), 6, "A10 (>= 9) keeps the scaled value");
    }
}
