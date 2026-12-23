use sts2_content::cards::colorless::is_visual_pool_colorless;
use sts2_core::cards::CardId;

#[test]
fn token_cards_are_visual_pool_colorless() {
    assert!(
        is_visual_pool_colorless(CardId::SovereignBlade),
        "SOVEREIGN_BLADE (Token) must count as colorless for HeirloomHammer",
    );
}

#[test]
fn colorless_proper_cards_are_visual_pool_colorless() {
    // Both EQUILIBRIUM and SECRET_WEAPON are colorless-proper.
    assert!(is_visual_pool_colorless(CardId::Equilibrium));
    assert!(is_visual_pool_colorless(CardId::SecretWeapon));
    assert!(is_visual_pool_colorless(CardId::Alchemize));
}

#[test]
fn character_cards_are_not_visual_pool_colorless() {
    // Character-pool cards (RegentCardPool / IroncladCardPool) are NOT colorless.
    assert!(
        !is_visual_pool_colorless(CardId::StrikeIronclad),
        "an Ironclad card must not count as colorless",
    );
    assert!(
        !is_visual_pool_colorless(CardId::HeirloomHammer),
        "a Regent Rare must not count as colorless",
    );
}

#[test]
fn status_cards_are_not_visual_pool_colorless() {
    assert!(
        !is_visual_pool_colorless(CardId::Slimed),
        "SLIMED (Status) must not count as colorless",
    );
    assert!(
        !is_visual_pool_colorless(CardId::Dazed),
        "DAZED (Status) must not count as colorless",
    );
}
