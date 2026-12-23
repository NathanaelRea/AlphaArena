use super::*;

#[derive(Clone, Debug)]
pub struct Dungeon {
    pub hp: i32,
    enemy: i32,
    mana: i32,
    room: i32,
    round: i32,
    armor: i32,
    turn: usize,
    role: usize,
    monsters: [i32; 4],
    level: i32,
    power: i32,
}
impl Scenario for Dungeon {
    const GAME: &'static str = "dungeon";
    const PLAYERS: usize = 4;
    const SHARED: bool = true;
    const FEATURES: &'static [&'static str] = &[
        "hp",
        "enemy",
        "mana",
        "room",
        "round",
        "armor",
        "role",
        "attack",
        "power",
        "difficulty",
    ];
    const MOVES: &'static [&'static str] =
        &["strike", "focus", "shield", "heal", "blast", "ambush"];
    fn settings(s: Schema) -> Schema {
        s.setting(Setting::int("power", 3, 9, 6))
            .setting(Setting::int("rotation", 0, 3, 0))
    }
    fn start(seed: u64, s: &Settings) -> Self {
        let mut rng = Rng::new(seed);
        let monsters = std::array::from_fn(|_| rng.range(3, 7));
        Self {
            hp: 16,
            enemy: monsters[0] + 6,
            room: 0,
            round: 0,
            turn: 0,
            armor: 0,
            mana: 3,
            role: s.int("rotation") as usize,
            monsters,
            level: s.int("difficulty") as i32,
            power: s.int("power") as i32,
        }
    }
    fn actor(&self) -> usize {
        self.turn % 4
    }
    fn view(&self) -> Vec<i32> {
        vec![
            self.hp,
            self.enemy,
            self.mana,
            self.room,
            self.round,
            self.armor,
            ((self.actor() + self.role) % 4) as i32,
            self.monsters[self.room.min(3) as usize] + self.level,
            self.power,
            self.level,
        ]
    }
    fn legal(&self) -> Vec<usize> {
        let mut v = vec![0, 1];
        if self.mana > 0 {
            v.push(2 + (self.actor() + self.role) % 4);
        }
        v
    }
    fn apply(&mut self, a: usize) {
        if a >= 2 {
            self.mana -= 1;
        }
        match a {
            0 => self.enemy -= 2,
            1 => self.mana = (self.mana + 2).min(6),
            2 => self.armor += self.power,
            3 => self.hp = (self.hp + self.power - 1).min(16),
            4 => self.enemy -= self.power + 1,
            _ => self.enemy -= if self.enemy <= 5 { self.power + 2 } else { 4 },
        }
        self.turn += 1;
        if self.enemy <= 0 {
            self.room += 1;
            self.armor = 0;
            self.round = 0;
            if self.room < 4 {
                self.enemy = self.monsters[self.room as usize] + 6 + self.level;
            }
        } else if self.turn.is_multiple_of(4) {
            self.hp -= (self.monsters[self.room as usize] + self.level - self.armor).max(0);
            self.armor = 0;
            self.round += 1;
        }
    }
    fn points(&self, _: usize) -> i32 {
        self.room - 4
    }
    fn finished(&self) -> bool {
        self.room == 4 || self.hp <= 0 || self.round >= 4
    }
    fn bot(&self) -> usize {
        if self.enemy <= 2 {
            return 0;
        }
        let role = (self.actor() + self.role) % 4;
        if self.mana == 0 {
            return if self.enemy <= 4 { 0 } else { 1 };
        }
        match role {
            0 if self.enemy >= 9 && self.armor == 0 => 2,
            1 if self.hp <= 10 => 3,
            2 => 4,
            3 if self.enemy <= 5 => 5,
            _ if self.mana <= 1 && self.enemy > 5 => 1,
            _ => 0,
        }
    }
}
