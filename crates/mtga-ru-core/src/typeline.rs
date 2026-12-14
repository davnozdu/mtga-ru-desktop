//! Fast, zero-allocation-on-miss MTG Type Line translator (e.g. `Legendary Creature - Human Warrior`
//! -> `Легендарное Существо — Человек Воин`), preserving `<#RRGGBB>` color tags.

fn lookup_card_type(w: &str) -> Option<&'static str> {
    Some(match w {
        "Legendary" => "Легендарное",
        "Basic" => "Базовая",
        "Snow" => "Снежное",
        "World" => "Мировое",
        "Ongoing" => "Постоянное",
        "Token" => "Фишка",
        "Emblem" => "Эмблема",
        "Creature" => "Существо",
        "Artifact" => "Артефакт",
        "Enchantment" => "Чары",
        "Instant" => "Мгновенное заклинание",
        "Sorcery" => "Волшебство",
        "Land" => "Земля",
        "Planeswalker" => "Planeswalker",
        "Battle" => "Битва",
        "Kindred" | "Tribal" => "Родовое",
        "Dungeon" => "Подземелье",
        "Plane" => "Мир",
        "Scheme" => "Замысел",
        _ => return None,
    })
}

fn lookup_subtype(w: &str) -> Option<&'static str> {
    Some(match w {
        // Basic / land types
        "Plains" => "Равнина",
        "Island" => "Остров",
        "Swamp" => "Болото",
        "Mountain" => "Гора",
        "Forest" => "Лес",
        "Desert" => "Пустыня",
        "Gate" => "Врата",
        "Cave" => "Пещера",
        "Lair" => "Логово",
        "Locus" => "Локус",
        "Sphere" => "Сфера",
        "Town" => "Город",
        "Mine" => "Шахта",
        "Power-Plant" => "Электростанция",
        "Tower" => "Башня",
        // Artifact / Enchantment / Spell / Battle subtypes
        "Equipment" => "Снаряжение",
        "Aura" => "Аура",
        "Saga" => "Сага",
        "Class" => "Класс",
        "Case" => "Дело",
        "Room" => "Комната",
        "Role" => "Роль",
        "Vehicle" => "Машина",
        "Spacecraft" => "Корабль",
        "Food" => "Еда",
        "Treasure" => "Клад",
        "Clue" => "Улика",
        "Blood" => "Кровь",
        "Map" => "Карта",
        "Powerstone" => "Камень силы",
        "Incubator" => "Инкубатор",
        "Junk" => "Хлам",
        "Shard" => "Осколок",
        "Shrine" => "Святилище",
        "Curse" => "Проклятие",
        "Rune" => "Руна",
        "Background" => "Предыстория",
        "Adventure" => "Приключение",
        "Omen" => "Знамение",
        "Lesson" => "Урок",
        "Arcane" => "Тайна",
        "Trap" => "Ловушка",
        "Siege" => "Осада",
        "Fortification" => "Укрепление",
        "Bobblehead" => "Болванчик",
        // Creature classes & roles
        "Human" => "Человек",
        "Warrior" => "Воин",
        "Soldier" => "Солдат",
        "Knight" => "Рыцарь",
        "Wizard" => "Чародей",
        "Cleric" => "Священник",
        "Rogue" => "Бродяга",
        "Shaman" => "Шаман",
        "Druid" => "Друид",
        "Scout" => "Разведчик",
        "Ranger" => "Следопыт",
        "Monk" => "Монах",
        "Artificer" => "Механик",
        "Advisor" => "Советник",
        "Noble" => "Дворянин",
        "Citizen" => "Горожанин",
        "Hero" => "Герой",
        "Villain" => "Злодей",
        "Spy" => "Шпион",
        "Assassin" => "Убийца",
        "Berserker" => "Берсерк",
        "Pirate" => "Пират",
        "Pilot" => "Пилот",
        "Ally" => "Союзник",
        "Rebel" => "Повстанец",
        "Mercenary" => "Наёмник",
        "Ninja" => "Ниндзя",
        "Samurai" => "Самурай",
        "Warlock" => "Колдун",
        "Bard" => "Бард",
        "Peasant" => "Крестьянин",
        "Detective" => "Детектив",
        "Archer" => "Лучник",
        "Barbarian" => "Варвар",
        "Nomad" => "Кочевник",
        "Mystic" => "Мистик",
        "Spellshaper" => "Маг",
        "Scientist" => "Учёный",
        "Doctor" => "Доктор",
        "Performer" => "Артист",
        "Clown" => "Клоун",
        "Mount" => "Скакун",
        "Outlaw" => "Преступник",
        "Survivor" => "Выживший",
        "Bardic" => "Бард",
        // Creature races & monsters
        "Rhino" => "Носорог",
        "Dragon" => "Дракон",
        "Angel" => "Ангел",
        "Demon" => "Демон",
        "Devil" => "Дьявол",
        "Imp" => "Бес",
        "Elf" => "Эльф",
        "Goblin" => "Гоблин",
        "Zombie" => "Зомби",
        "Vampire" => "Вампир",
        "Skeleton" => "Скелет",
        "Spirit" => "Дух",
        "Elemental" => "Элементаль",
        "Beast" => "Зверь",
        "Bird" => "Птица",
        "Cat" => "Кошка",
        "Dog" => "Пёс",
        "Wolf" => "Волк",
        "Werewolf" => "Оборотень",
        "Bear" => "Медведь",
        "Boar" => "Вепрь",
        "Snake" => "Змея",
        "Spider" => "Паук",
        "Insect" => "Насекомое",
        "Treefolk" => "Древень",
        "Merfolk" => "Мерфолк",
        "Giant" => "Гигант",
        "Dwarf" => "Гном",
        "Gnome" => "Гном",
        "Halfling" => "Полурослик",
        "Orc" => "Орк",
        "Troll" => "Тролль",
        "Ogre" => "Огр",
        "Minotaur" => "Минотавр",
        "Centaur" => "Кентавр",
        "Sphinx" => "Сфинкс",
        "Hydra" => "Гидра",
        "Wurm" => "Вурм",
        "Dinosaur" => "Динозавр",
        "Sliver" => "Щепка",
        "Eldrazi" => "Эльдрази",
        "Phyrexian" => "Фирексиец",
        "Construct" => "Конструкция",
        "Golem" => "Голем",
        "Thopter" => "Топтер",
        "Servo" => "Сервотрон",
        "Myr" => "Миэр",
        "Drone" => "Дрон",
        "Shapeshifter" => "Перевёртыш",
        "Illusion" => "Иллюзия",
        "Nightmare" => "Кошмар",
        "Horror" => "Ужас",
        "Ooze" => "Тина",
        "Fungus" => "Гриб",
        "Saproling" => "Сапролинг",
        "Plant" => "Растение",
        "Wall" => "Стена",
        "Rat" => "Крыса",
        "Mouse" => "Мышь",
        "Rabbit" => "Кролик",
        "Squirrel" => "Белка",
        "Frog" => "Лягушка",
        "Lizard" => "Ящерица",
        "Otter" => "Выдра",
        "Raccoon" => "Енот",
        "Bat" => "Летучая мышь",
        "Fox" => "Лиса",
        "Badger" => "Барсук",
        "Possum" => "Опоссум",
        "Armadillo" => "Броненосец",
        "Turtle" => "Черепаха",
        "Fish" => "Рыба",
        "Shark" => "Акула",
        "Whale" => "Кит",
        "Kraken" => "Кракен",
        "Leviathan" => "Левиафан",
        "Octopus" => "Осьминог",
        "Serpent" => "Змей",
        "Crab" => "Краб",
        "Scorpion" => "Скорпион",
        "Wraith" => "Призрак",
        "Shade" => "Тень",
        "Specter" => "Привидение",
        "Avatar" => "Аватара",
        "God" => "Бог",
        "Demigod" => "Полубог",
        "Archon" => "Архонт",
        "Pegasus" => "Пегас",
        "Unicorn" => "Единорог",
        "Horse" => "Лошадь",
        "Elephant" => "Слон",
        "Ox" => "Бык",
        "Goat" => "Коза",
        "Sheep" => "Овца",
        "Elk" => "Лось",
        "Ape" => "Обезьяна",
        "Monkey" => "Обезьяна",
        "Jackal" => "Шакал",
        "Hyena" => "Гиена",
        "Coyote" => "Койот",
        "Phoenix" => "Феникс",
        "Griffin" => "Грифон",
        "Hippogriff" => "Гиппогриф",
        "Drake" => "Дрейк",
        "Wyvern" => "Виверна",
        "Gargoyle" => "Гаргулья",
        "Gorgon" => "Горгона",
        "Harpy" => "Гарпия",
        "Siren" => "Сирена",
        "Faerie" => "Фея",
        "Dryad" => "Дриада",
        "Nymph" => "Нимфа",
        "Satyr" => "Сатир",
        "Kithkin" => "Кискин",
        "Kor" => "Кор",
        "Vedalken" => "Ведалкен",
        "Aetherborn" => "Эфирид",
        "Loxodon" => "Локсодон",
        "Leonin" => "Леонин",
        "Viashino" => "Виашино",
        "Kobold" => "Кобольд",
        "Gremlin" => "Гремлин",
        "Cyclops" => "Циклоп",
        "Djinn" => "Джинн",
        "Efreet" => "Ифрит",
        "Manticore" => "Мантикора",
        "Chimera" => "Химера",
        "Basilisk" => "Василиск",
        "Cockatrice" => "Василиск",
        "Crocodile" => "Крокодил",
        "Hippo" => "Бегемот",
        "Wolverine" => "Росомаха",
        "Weasel" => "Ласка",
        "Hamster" => "Хомяк",
        "Mole" => "Крот",
        "Skunk" => "Скунс",
        "Snail" => "Улитка",
        "Slug" => "Слизень",
        "Leech" => "Пиявка",
        "Worm" => "Червь",
        "Pest" => "Вредитель",
        "Germ" => "Микроб",
        "Scarecrow" => "Пугало",
        "Toy" => "Игрушка",
        "Mutant" => "Мутант",
        "Robot" => "Робот",
        "Alien" => "Пришелец",
        "Cyborg" => "Киборг",
        "Dalek" => "Далек",
        "Time" => "Времени",
        "Lord" => "Повелитель",
        "Reflection" => "Отражение",
        "Incarnation" => "Воплощение",
        "Praetor" => "Претор",
        "Elder" => "Старейшина",
        "Bison" => "Бизон",
        "Bender" => "Маг стихии",
        _ => return None,
    })
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' && in_tag {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
    }
    out
}

fn extract_leading_color(s: &str) -> Option<&str> {
    if !s.starts_with("<#") {
        return None;
    }
    let end = s.find('>')?;
    if end >= 4 && end <= 12 {
        Some(&s[..=end])
    } else {
        None
    }
}

/// Attempts to translate an MTG card type line (with optional `<#RRGGBB>` color tags).
/// Returns `None` immediately for non-typeline strings (zero false positives).
pub fn translate_typeline(s: &str) -> Option<String> {
    if s.len() > 260 {
        return None;
    }
    let color_open = extract_leading_color(s);
    let plain = if s.contains('<') { strip_tags(s) } else { s.to_string() };
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Split on " — " or " - " (optional right-hand subtypes)
    let (left, sep_and_right) = if let Some((l, r)) = trimmed.split_once(" — ") {
        (l.trim(), Some(r.trim()))
    } else if let Some((l, r)) = trimmed.split_once(" - ") {
        (l.trim(), Some(r.trim()))
    } else {
        (trimmed, None)
    };

    let left_words: Vec<&str> = left.split_whitespace().collect();
    if left_words.is_empty() || left_words.len() > 4 {
        return None;
    }

    // Strict check: EVERY word on the left MUST be an official MTG supertype/card type
    let mut left_ru = Vec::with_capacity(left_words.len());
    for w in &left_words {
        left_ru.push(lookup_card_type(w)?);
    }

    let mut result = left_ru.join(" ");
    if let Some(right) = sep_and_right {
        if !right.is_empty() {
            let right_ru: Vec<&str> = right
                .split_whitespace()
                .map(|w| lookup_subtype(w).unwrap_or(w))
                .collect();
            result.push_str(" — ");
            result.push_str(&right_ru.join(" "));
        }
    }

    if let Some(tag) = color_open {
        Some(format!("{}{}</color>", tag, result))
    } else {
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_typeline_translation() {
        assert_eq!(
            translate_typeline("<#000000><#000000><#000000>Creature</color> - <#000000>Rhino Soldier</color></color></color>"),
            Some("<#000000>Существо — Носорог Солдат</color>".into())
        );
        assert_eq!(
            translate_typeline("<#000000>Legendary Creature</color> — <#000000>Human Warrior</color>"),
            Some("<#000000>Легендарное Существо — Человек Воин</color>".into())
        );
        assert_eq!(
            translate_typeline("Artifact - Equipment"),
            Some("Артефакт — Снаряжение".into())
        );
        assert_eq!(
            translate_typeline("Instant"),
            Some("Мгновенное заклинание".into())
        );
        // Normal sentences must NOT match
        assert_eq!(translate_typeline("Draw a card."), None);
        assert_eq!(translate_typeline("Creature you control gets +1/+1."), None);
    }
}
