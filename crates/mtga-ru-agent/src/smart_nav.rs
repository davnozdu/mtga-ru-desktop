//! Предсказание фокуса геймпада в матче: чистая логика выбора цели без обращений к Unity (тестируется на любой ОС).
//!
//! Нейросеть здесь не нужна: игра сама помечает каждую сущность подсветкой (`HighlightType`), поэтому
//! «на что можно нажать сейчас» известно точно. Модуль только расставляет приоритеты:
//! допустимые цели и кнопки хода → нежелательные цели → остальные карты → второстепенные элементы.
//! Второстепенное никогда не блокируется: до него можно дойти, если в нужную сторону ничего важнее нет.

use crate::nav_dirs::{DIR_DOWN, DIR_LEFT, DIR_RIGHT, DIR_UP};

/// Значения `HighlightType` игры.
pub const HL_NONE: u8 = 0;
pub const HL_COLD: u8 = 1;
pub const HL_TEPID: u8 = 2;
pub const HL_HOT: u8 = 3;
pub const HL_AUTO_PAY: u8 = 4;
pub const HL_SELECTED: u8 = 5;
pub const HL_COLD_MANA: u8 = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// Неопознанный элемент (кнопки браузеров выбора, шестерёнка настроек и т. п.)
    Other,
    Card,
    /// Портрет игрока
    Avatar,
    /// Кнопка решения: «Далее», «Завершить ход», «Атаковать», «Отмена». Число — её важность (см. `button_prio`).
    Action(u8),
    /// Стопы фаз, дублирующие элементы — в последнюю очередь
    Minor,
}

/// Что сейчас требует игра.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    /// Решения не требуется
    Idle,
    /// Обычный приоритет: разыграть карту или передать ход
    Actions,
    /// Нужно выбрать: цель, атакующих, блокирующих, оплату, карту…
    Choose,
    /// Объявление атаки: по сути два ответа — «Все в атаку» или «Без атак»
    Attack,
    /// Окно, где раскладывают карты: предсказание, наблюдение, возврат после муллигана
    Arrange,
}

impl Stage {
    pub fn choosing(self) -> bool {
        matches!(self, Stage::Choose | Stage::Attack | Stage::Arrange)
    }
}

/// Кандидат: координаты в пикселях, начало — левый нижний угол.
#[derive(Clone, Copy, Debug)]
pub struct Cand {
    pub x: f32,
    pub y: f32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub class: Class,
    pub hl: u8,
    pub hand: bool,
    /// Земля в руке, которую можно разыграть
    pub land: bool,
}

impl Cand {
    fn contains(&self, cx: f32, cy: f32) -> bool {
        cx >= self.x0 && cx <= self.x1 && cy >= self.y0 && cy <= self.y1
    }
    fn dist(&self, cx: f32, cy: f32) -> f32 {
        if self.contains(cx, cy) { 0.0 } else { (self.x - cx).hypot(self.y - cy) }
    }
    fn is_entity(&self) -> bool {
        matches!(self.class, Class::Card | Class::Avatar)
    }
    fn is_hot(&self) -> bool {
        self.is_entity() && matches!(self.hl, HL_HOT | HL_TEPID)
    }
    fn is_cold(&self) -> bool {
        self.is_entity() && matches!(self.hl, HL_COLD | HL_COLD_MANA | HL_AUTO_PAY)
    }
}

/// Важность кнопки: 4 — главная, 3 — подтверждение, 2 — равноправный ответ («Да», цвет, «Без атак»), 1 — отмена и
/// служебные, 0 — сейчас не нажимается. Сам фокус встаёт на кнопки от 2, на отмену — только если больше выбирать нечего.
/// `cancel` нужен отдельно: когда других кнопок нет, игра рисует «Отмену» в стиле главной.
pub fn button_prio(tag: i32, style: i32, enabled: bool, cancel: bool) -> u8 {
    if !enabled || style == 7 {
        return 0; // выключена или Waiting («ждём соперника»)
    }
    match (tag, style) {
        (3, _) | (_, 10 | 11 | 12 | 13) => 1, // «Разрешить всё», переключатели, «Показать все», вкладки зон
        _ if cancel => 1,
        (_, 1) | (1, _) => 4,     // Main или Tag = Primary
        (_, 6 | 8 | 9 | 14) => 3, // Escalated, OpponentsTurn, Tepid
        (_, 5) => 2,              // Secondary
        _ => 1,
    }
}

/// Отказ это или ответ — по ключу строки игры, поэтому от языка не зависит.
pub fn is_cancel_key(key: &str) -> bool {
    let k = key.rsplit('/').next().unwrap_or(key);
    ["Cancel", "Decline", "Button_Back", "Abort"].iter().any(|w| k.contains(w))
}

/// Что требует игра — по имени её «рабочего процесса».
pub fn stage_of(workflow: &str) -> Stage {
    match workflow {
        "" | "NullWorkflow" | "IntermissionWorkflow" => Stage::Idle,
        // Варианты с `_Browser` — уже окно выбора, а не обычный ход
        "ActionsAvailableWorkflow" | "ActionsAvailableWorkflow_NPE" => Stage::Actions,
        w if w.starts_with("DeclareAttackers") => Stage::Attack,
        // Предсказание, наблюдение, возврат карт после муллигана: сначала карта, потом «Готово»
        w if ["Scry", "Surveil", "London", "Explore"].iter().any(|k| w.contains(k)) => Stage::Arrange,
        _ => Stage::Choose,
    }
}

/// «B — закрыть», пока открыто окно карты.
pub const HINT_CLOSE: u8 = 8;

/// Подсказка кнопок у рамки. Номера совпадают с `HINTS` в scripts/gen_hints.py.
pub fn hint(stage: Stage, c: &Cand) -> u8 {
    if stage == Stage::Arrange && c.class == Class::Card {
        return 3;
    }
    let stage = if stage.choosing() { Stage::Choose } else { stage };
    match c.class {
        Class::Action(p) if p >= 4 => 5, // главная кнопка: A или Y
        Class::Action(p) if p >= 1 => 6,
        Class::Card if stage == Stage::Choose && c.hl == HL_SELECTED => 4,
        Class::Card if stage == Stage::Choose && (c.is_hot() || c.is_cold()) => 3,
        Class::Card if stage == Stage::Actions && c.is_hot() => if c.hand { 1 } else { 7 },
        Class::Card => 2,
        Class::Avatar if stage == Stage::Choose && (c.is_hot() || c.is_cold()) => 6,
        _ => 0,
    }
}

fn tier(stage: Stage, has_marked: bool, window: bool, c: &Cand) -> u8 {
    let stage = if stage.choosing() { Stage::Choose } else { stage };
    match (stage, c.class) {
        (_, Class::Minor) => 4,
        (_, Class::Action(0)) => 4,
        (Stage::Choose, Class::Action(_)) => 0,
        (Stage::Choose, _) if has_marked => {
            if c.is_hot() || (c.is_entity() && c.hl == HL_SELECTED) {
                0
            } else if c.is_cold() {
                1
            } else if c.class == Class::Other {
                3
            } else {
                2
            }
        }
        // Окно без подсветки («выберите цвет», «Х», раскопки): важны и карты, и неопознанные кнопки окна
        (Stage::Choose, _) if window => 0,
        // Вопрос поверх стола («Да / Нет», «чётное / нечётное»): отвечают кнопками, карты ни при чём
        (Stage::Choose, Class::Other) => 1,
        (Stage::Choose, _) => 2,
        // Обычный ход: сначала то, что можно разыграть или активировать, потом кнопки и остальные карты
        (_, Class::Card) if c.is_hot() => 0,
        (_, Class::Card | Class::Action(_)) => 1,
        (_, Class::Avatar) => 2,
        (_, Class::Other) => 3,
    }
}

/// Открыто окно поверх стола: портретов и руки не видно.
fn in_window(cs: &[Cand]) -> bool {
    !cs.iter().any(|c| c.hand || c.class == Class::Avatar)
}

fn has_marked(cs: &[Cand]) -> bool {
    cs.iter().any(|c| c.is_hot() || c.is_cold() || (c.is_entity() && c.hl == HL_SELECTED))
}

fn min_by_key<'a>(it: impl Iterator<Item = (usize, &'a Cand)>, key: impl Fn(&Cand) -> f32) -> Option<usize> {
    it.map(|(i, c)| (i, key(c)))
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(i, _)| i)
}

/// Самая важная кнопка решения с важностью не ниже `min_prio`.
pub fn best_action(cs: &[Cand], min_prio: u8) -> Option<usize> {
    let mut best: Option<(u8, usize)> = None;
    for (i, c) in cs.iter().enumerate() {
        if let Class::Action(p) = c.class {
            if p >= min_prio.max(1) && best.map(|(b, _)| p > b).unwrap_or(true) {
                best = Some((p, i));
            }
        }
    }
    best.map(|(_, i)| i)
}

/// Куда поставить фокус без участия игрока, когда игра задала новый вопрос. `None` — оставить как есть.
/// `stay` — игрок только что сам выбрал или применил карту под рамкой: пока её можно применить, не уводим.
pub fn predict(stage: Stage, cs: &[Cand], cx: f32, cy: f32, stay: bool) -> Option<usize> {
    let all = || cs.iter().enumerate();
    match stage {
        Stage::Idle => None,
        Stage::Attack => {
            if picks_attack_target(cs) {
                return predict(Stage::Choose, cs, cx, cy, stay);
            }
            // Игрок сам отмечает существ — остаёмся на них, иначе сразу кнопка атаки. Пока никто не отмечен,
            // рамка могла остаться на существе от прошлого вопроса (например, оно было целью заклинания)
            let picking = stay && cs.iter().any(|c| c.class == Class::Card && c.hl == HL_SELECTED);
            if let (true, Some((i, _))) = (picking, all().find(|(_, c)| is_attacker(c) && c.contains(cx, cy))) {
                return Some(i);
            }
            best_action(cs, 3).or_else(|| predict(Stage::Choose, cs, cx, cy, stay))
        }
        Stage::Arrange => min_by_key(all().filter(|(_, c)| c.class == Class::Card), |c| c.dist(cx, cy))
            .filter(|_| in_window(cs))
            .or_else(|| predict(Stage::Choose, cs, cx, cy, stay)),
        Stage::Choose => min_by_key(all().filter(|(_, c)| c.is_hot()), |c| c.dist(cx, cy))
            .or_else(|| {
                // Всё нужное уже выбрано — остаётся подтвердить
                if cs.iter().any(|c| c.is_entity() && c.hl == HL_SELECTED) { best_action(cs, 2) } else { None }
            })
            .or_else(|| min_by_key(all().filter(|(_, c)| c.is_cold()), |c| c.dist(cx, cy)))
            .or_else(|| best_action(cs, 3))
            // Равноправные ответы («Да / Нет», цвета): верхний левый, дальше стрелками
            .or_else(|| min_by_key(all().filter(|(_, c)| c.class == Class::Action(2)), |c| c.x - c.y * 4.0))
            .or_else(|| min_by_key(all().filter(|(_, c)| c.class == Class::Card), |c| c.dist(cx, cy)).filter(|_| in_window(cs)))
            .or_else(|| best_action(cs, 1)),
        Stage::Actions => {
            let here = |hand: bool| all().find(|(_, c)| c.is_hot() && (c.hand || !hand) && c.contains(cx, cy)).map(|(i, _)| i);
            if let (true, Some(i)) = (stay, here(false)) {
                return Some(i);
            }
            // Ход почти всегда начинается с земли. Подсвечена она, только пока её можно разыграть,
            // поэтому после розыгрыша фокус сам перейдёт к заклинаниям
            if let Some(i) = min_by_key(all().filter(|(_, c)| c.land && c.hand && c.is_hot()), |c| (c.x - cx).abs()) {
                return Some(i);
            }
            // Уже стоим на карте руки, которую можно разыграть, — не дёргаем фокус
            if let Some(i) = here(true) {
                return Some(i);
            }
            // Окно поверх стола (просмотр кладбища, варианты): смотрят карты, а кнопка там — закрыть
            if in_window(cs) {
                let card = |hot: bool| {
                    min_by_key(all().filter(|(_, c)| c.class == Class::Card && (!hot || c.is_hot())), |c| c.dist(cx, cy))
                };
                if let Some(i) = card(true).or_else(|| card(false)) {
                    return Some(i);
                }
            }
            min_by_key(all().filter(|(_, c)| c.is_hot() && c.hand), |c| (c.x - cx).abs())
                .or_else(|| best_action(cs, 3))
        }
    }
}

fn cone(cs: &[Cand], ok: impl Fn(&Cand) -> bool, dir: u8, cx: f32, cy: f32, diag: f32) -> Option<usize> {
    for &(ratio, weight) in &[(2.2f32, 2.0f32), (6.5, 3.6)] {
        let mut best: Option<(f32, usize)> = None;
        for (i, c) in cs.iter().enumerate() {
            if !ok(c) || c.contains(cx, cy) {
                continue;
            }
            let (dx, dy) = ((c.x - cx) / diag, (c.y - cy) / diag);
            let (primary, secondary) = match dir {
                DIR_UP => (dy, dx.abs()),
                DIR_DOWN => (-dy, dx.abs()),
                DIR_LEFT => (-dx, dy.abs()),
                DIR_RIGHT => (dx, dy.abs()),
                _ => return None,
            };
            if primary <= 0.004 || secondary > primary * ratio {
                continue;
            }
            let score = primary + secondary * weight;
            if best.map(|(b, _)| score < b).unwrap_or(true) {
                best = Some((score, i));
            }
        }
        if let Some((_, i)) = best {
            return Some(i);
        }
    }
    None
}

/// Следующая цель по кругу слева направо (или обратно); цели с одинаковым X упорядочены снизу вверх,
/// поэтому обход гарантированно посещает каждую.
fn cycle(cs: &[Cand], ok: impl Fn(&Cand) -> bool, dir: u8, cx: f32, cy: f32) -> Option<usize> {
    let mut order: Vec<usize> = (0..cs.len()).filter(|&i| ok(&cs[i])).collect();
    let cmp = |a: (f32, f32), b: (f32, f32)| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
    order.sort_by(|&a, &b| cmp((cs[a].x, cs[a].y), (cs[b].x, cs[b].y)));
    if dir == DIR_LEFT {
        order.reverse();
    }
    // Текущая цель — ближайшая из тех, внутри которых стоит фокус; иначе ищем первую дальше по ходу
    let here = min_by_key(cs.iter().enumerate().filter(|(_, c)| ok(c) && c.contains(cx, cy)), |c| {
        (c.x - cx).hypot(c.y - cy)
    });
    let next = match here.and_then(|h| order.iter().position(|&i| i == h)) {
        Some(p) => order[(p + 1) % order.len()],
        None => {
            let ahead = |c: &Cand| if dir == DIR_RIGHT { c.x > cx } else { c.x < cx };
            *order.iter().find(|&&i| ahead(&cs[i])).or(order.first())?
        }
    };
    (here != Some(next)).then_some(next)
}

/// Ближайшая по X карта, которую можно применить: в руке или на столе не выше `max_y`.
pub fn nearest_usable(cs: &[Cand], hand: bool, max_y: f32, cx: f32) -> Option<usize> {
    let ok = |c: &Cand| c.class == Class::Card && c.is_hot() && c.hand == hand && c.y <= max_y;
    min_by_key(cs.iter().enumerate().filter(|(_, c)| ok(c)), |c| (c.x - cx).abs())
}

/// Влево/вправо по руке в свой ход — по кругу: карты, которые можно разыграть → кнопка хода → остальные карты руки.
/// `None`, если разыграть нечего: тогда рука листается подряд.
pub fn hand_step(cs: &[Cand], dir: u8, cx: f32) -> Option<usize> {
    if !matches!(dir, DIR_LEFT | DIR_RIGHT) {
        return None;
    }
    let row = |hot: bool| {
        let mut v: Vec<usize> = (0..cs.len())
            .filter(|&i| cs[i].hand && cs[i].class == Class::Card && cs[i].is_hot() == hot)
            .collect();
        v.sort_by(|&a, &b| cs[a].x.partial_cmp(&cs[b].x).unwrap_or(std::cmp::Ordering::Equal));
        v
    };
    let mut order = row(true);
    if order.is_empty() {
        return None;
    }
    order.extend(best_action(cs, 3));
    order.extend(row(false));
    let here = min_by_key(cs.iter().enumerate().filter(|(_, c)| c.hand && c.class == Class::Card), |c| (c.x - cx).abs())?;
    let p = order.iter().position(|&i| i == here)?;
    let n = order.len();
    let next = order[if dir == DIR_RIGHT { (p + 1) % n } else { (p + n - 1) % n }];
    (next != here).then_some(next)
}

/// Следующая кнопка по кругу: снизу вверх, а в одном ряду — слева направо.
fn button_ring(cs: &[Cand], here: usize, forward: bool) -> usize {
    let mut order: Vec<usize> = (0..cs.len()).filter(|&i| matches!(cs[i].class, Class::Action(p) if p >= 1)).collect();
    let key = |i: usize| ((cs[i].y / 40.0).round(), cs[i].x);
    order.sort_by(|&a, &b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
    let n = order.len();
    match order.iter().position(|&i| i == here) {
        Some(p) => order[if forward { (p + 1) % n } else { (p + n - 1) % n }],
        None => here,
    }
}

/// Вопрос, на который отвечают кнопками: вдоль их ряда ходим только между ними, поперёк — к остальному.
fn answer_step(cs: &[Cand], dir: u8, cx: f32, cy: f32) -> Option<usize> {
    let button = |c: &Cand| matches!(c.class, Class::Action(p) if p >= 1);
    let h = (0..cs.len()).find(|&i| button(&cs[i]) && cs[i].contains(cx, cy))?;
    let far = |f: &dyn Fn(&Cand) -> f32| cs.iter().filter(|c| button(c)).map(|c| (f(c) - f(&cs[h])).abs()).fold(0.0, f32::max);
    let (dx, dy) = (far(&|c| c.x), far(&|c| c.y));
    if dx.max(dy) < 1.0 {
        return None;
    }
    let along = if dy > dx { matches!(dir, DIR_UP | DIR_DOWN) } else { matches!(dir, DIR_LEFT | DIR_RIGHT) };
    along.then(|| button_ring(cs, h, matches!(dir, DIR_UP | DIR_RIGHT)))
}

fn is_attacker(c: &Cand) -> bool {
    c.class == Class::Card && (c.is_hot() || c.hl == HL_SELECTED)
}

/// Игра спрашивает, кого атаковать (подсвечен портрет), — это обычный выбор цели.
fn picks_attack_target(cs: &[Cand]) -> bool {
    cs.iter().any(|c| c.class == Class::Avatar && c.is_hot())
}

/// Объявление атаки. С кнопки любая сторона, кроме «влево», ведёт на другую кнопку, «влево» — к своим существам.
/// С существа: влево/вправо — по существам, вверх/вниз — к соседнему ряду или обратно на кнопку.
fn attack_step(cs: &[Cand], dir: u8, cx: f32, cy: f32, diag: f32) -> Option<usize> {
    let button = |c: &Cand| matches!(c.class, Class::Action(p) if p >= 1);
    let here = |ok: &dyn Fn(&Cand) -> bool| (0..cs.len()).find(|&i| ok(&cs[i]) && cs[i].contains(cx, cy));
    if let Some(h) = here(&button) {
        if dir == DIR_LEFT {
            let near = min_by_key(cs.iter().enumerate().filter(|(_, c)| is_attacker(c)), |c| (c.x - cx).hypot(c.y - cy));
            if near.is_some() {
                return near;
            }
        }
        return Some(button_ring(cs, h, dir != DIR_DOWN));
    }
    let main = best_action(cs, 1);
    if here(&is_attacker).is_none() {
        return main;
    }
    if matches!(dir, DIR_LEFT | DIR_RIGHT) {
        return cycle(cs, |c| is_attacker(c), dir, cx, cy).or(main);
    }
    cone(cs, |c| is_attacker(c), dir, cx, cy, diag).or(main)
}

/// Шаг рамки в сторону `dir` с учётом приоритетов.
pub fn step(stage: Stage, cs: &[Cand], dir: u8, cx: f32, cy: f32, sw: f32, sh: f32) -> Option<usize> {
    let diag = sw.hypot(sh).max(1.0);
    if stage == Stage::Attack && !picks_attack_target(cs) {
        if let Some(i) = attack_step(cs, dir, cx, cy, diag) {
            return Some(i);
        }
    }
    let stage = if stage.choosing() { Stage::Choose } else { stage };
    let marked = has_marked(cs);
    let window = in_window(cs);
    if stage == Stage::Choose && !marked {
        if let Some(i) = answer_step(cs, dir, cx, cy) {
            return Some(i);
        }
    }
    let t = |c: &Cand| tier(stage, marked, window, c);
    // Влево/вправо при выборе цели — по кругу только между допустимыми целями и кнопками решения;
    // к нежелательным целям, остальным картам и меню ведут вверх/вниз.
    if stage == Stage::Choose && marked && matches!(dir, DIR_LEFT | DIR_RIGHT) {
        let top = if cs.iter().any(|c| c.is_entity() && t(c) == 0) { 0 } else { 1 };
        if let Some(i) = cycle(cs, |c| t(c) <= top, dir, cx, cy) {
            return Some(i);
        }
    }
    // Свой ход: между тем, что можно применить, и кнопкой хода — тоже по кругу, минуя остальное.
    // С обычной карты листаем как раньше: игрок рассматривает стол.
    if stage == Stage::Actions && matches!(dir, DIR_LEFT | DIR_RIGHT) {
        let ring = |c: &Cand| c.is_hot() || matches!(c.class, Class::Action(p) if p >= 3);
        if cs.iter().any(|c| ring(c) && c.contains(cx, cy)) {
            if let Some(i) = cycle(cs, ring, dir, cx, cy) {
                return Some(i);
            }
        }
    }
    (0..=4u8).find_map(|level| cone(cs, |c| t(c) == level, dir, cx, cy, diag))
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1920.0;
    const H: f32 = 1080.0;

    fn c(x: f32, y: f32, class: Class, hl: u8) -> Cand {
        Cand { x, y, x0: x - 45.0, y0: y - 60.0, x1: x + 45.0, y1: y + 60.0, class, hl, hand: class == Class::Card && y < H * 0.28, land: false }
    }

    /// Стол: рука (0,1), мои существа (2,3), существа соперника (4,5), портреты (6,7), кнопки (8,9), стоп фазы (10), настройки (11)
    fn board(hl: [u8; 8]) -> Vec<Cand> {
        vec![
            c(800.0, 90.0, Class::Card, hl[0]),
            c(950.0, 90.0, Class::Card, hl[1]),
            c(700.0, 420.0, Class::Card, hl[2]),
            c(1000.0, 420.0, Class::Card, hl[3]),
            c(700.0, 700.0, Class::Card, hl[4]),
            c(1000.0, 700.0, Class::Card, hl[5]),
            c(960.0, 240.0, Class::Avatar, hl[6]),
            c(960.0, 1000.0, Class::Avatar, hl[7]),
            c(1780.0, 130.0, Class::Action(4), 0),
            c(1780.0, 260.0, Class::Action(2), 0),
            c(1150.0, 240.0, Class::Minor, 0),
            c(1870.0, 1040.0, Class::Other, 0),
        ]
    }

    #[test]
    fn turn_starts_on_playable_land() {
        let mut b = board([HL_HOT, HL_HOT, 0, 0, 0, 0, 0, 0]);
        b[1].land = true;
        // Даже если рамка осталась на заклинании с прошлого хода
        assert_eq!(predict(Stage::Actions, &b, 800.0, 90.0, false), Some(1));
        // Игрок сам выбрал заклинание — не уводим
        assert_eq!(predict(Stage::Actions, &b, 800.0, 90.0, true), Some(0));
        // Земля уже сыграна: вторая не подсвечена, идём к заклинанию
        b[1].hl = 0;
        assert_eq!(predict(Stage::Actions, &b, 950.0, 90.0, true), Some(0));
        // При выборе цели земля ничем не выделяется
        b[1].hl = HL_HOT;
        assert_eq!(predict(Stage::Choose, &b, 800.0, 90.0, true), Some(0));
    }

    #[test]
    fn opening_hand_goes_to_keep_not_mulligan() {
        let mut b: Vec<Cand> = (0..7).map(|i| c(300.0 + 200.0 * i as f32, 560.0, Class::Card, 0)).collect();
        b.push(c(780.0, 210.0, Class::Action(button_prio(0, 5, true, false)), 0)); // «Муллиган»
        b.push(c(1130.0, 210.0, Class::Action(button_prio(0, 1, true, false)), 0)); // «Оставить»
        b.push(c(1700.0, 990.0, Class::Other, 0)); // «Поле боя»
        assert_eq!(predict(Stage::Choose, &b, 900.0, 560.0, false), Some(8));
    }

    #[test]
    fn attack_is_a_choice_between_two_buttons() {
        // Могут атаковать 2 и 3; кнопки: 8 «Все в атаку», 9 над ней «Без атак»
        let mut b = board([0, 0, HL_HOT, HL_HOT, 0, 0, 0, 0]);
        let (all, none) = ((1780.0, 130.0), (1780.0, 260.0));
        assert_eq!(predict(Stage::Attack, &b, 700.0, 420.0, false), Some(8));
        for dir in [DIR_UP, DIR_DOWN, DIR_RIGHT] {
            assert_eq!(step(Stage::Attack, &b, dir, all.0, all.1, W, H), Some(9));
            assert_eq!(step(Stage::Attack, &b, dir, none.0, none.1, W, H), Some(8));
        }
        // Влево — выбрать существ по одному; по ним ходим только между собой, вниз — обратно к кнопке
        assert_eq!(step(Stage::Attack, &b, DIR_LEFT, all.0, all.1, W, H), Some(3));
        assert_eq!(step(Stage::Attack, &b, DIR_LEFT, 1000.0, 420.0, W, H), Some(2));
        assert_eq!(step(Stage::Attack, &b, DIR_RIGHT, 1000.0, 420.0, W, H), Some(2));
        assert_eq!(step(Stage::Attack, &b, DIR_DOWN, 1000.0, 420.0, W, H), Some(8));
        // Существо только что было целью заклинания, но для атаки ещё никто не отмечен
        assert_eq!(predict(Stage::Attack, &b, 1000.0, 420.0, true), Some(8));
        // Отметили существо сами — рамка остаётся на нём
        b[3].hl = HL_SELECTED;
        assert_eq!(predict(Stage::Attack, &b, 1000.0, 420.0, true), Some(3));
        // Второй кнопки нет — рамка стоит, а не уползает на карты
        b.remove(9);
        assert_eq!(step(Stage::Attack, &b, DIR_UP, all.0, all.1, W, H), Some(8));
        // Игра спрашивает, кого атаковать, — обычный выбор цели
        b[7].hl = HL_HOT;
        assert_eq!(predict(Stage::Attack, &b, 960.0, 900.0, false), Some(7));
    }

    #[test]
    fn buttons_are_ranked_by_meaning_not_by_paint() {
        let cancel = |k: &str| is_cancel_key(k);
        assert!(cancel("DuelScene/ClientPrompt/ClientPrompt_Button_Cancel"));
        assert!(cancel("DuelScene/ClientPrompt/Decline_Action"));
        assert!(cancel("DuelScene/ClientPrompt/ClientPrompt_Button_Back"));
        assert!(!cancel("DuelScene/ClientPrompt/ClientPrompt_Button_No"));
        assert!(!cancel("DuelScene/StartingPlayer/KeepPlural"));
        assert_eq!(button_prio(2, 1, true, true), 1); // «Отмена» в стиле главной
        assert_eq!(button_prio(3, 10, true, false), 1); // «Разрешить всё»
        assert_eq!(button_prio(1, 7, true, false), 0); // ждём соперника
        assert_eq!(button_prio(2, 5, true, false), 2);
    }

    #[test]
    fn every_kind_of_question_has_a_stage() {
        for (w, st) in [
            ("ActionsAvailableWorkflow", Stage::Actions),
            ("ActionsAvailableWorkflow_Browser", Stage::Choose),
            ("ActionsAvailableWorkflow_MultiZoneBrowser", Stage::Choose),
            ("DeclareAttackersWorkflow", Stage::Attack),
            ("DeclareBlockersWorkflow", Stage::Choose),
            ("ScryWorkflow", Stage::Arrange),
            ("SurveilWorkflow", Stage::Arrange),
            ("LondonWorkflow", Stage::Arrange),
            ("SelectColorWorkflow", Stage::Choose),
            ("IntermissionWorkflow", Stage::Idle),
        ] {
            assert_eq!(stage_of(w), st, "{w}");
        }
    }

    #[test]
    fn yes_no_over_the_board_ignores_cards() {
        // «Да» (8) и «Нет» (9) друг над другом, на столе полно карт без подсветки
        let mut b = board([0; 8]);
        b[8].class = Class::Action(2);
        assert_eq!(predict(Stage::Choose, &b, 800.0, 90.0, false), Some(9));
        assert_eq!(step(Stage::Choose, &b, DIR_UP, 1780.0, 130.0, W, H), Some(9));
        assert_eq!(step(Stage::Choose, &b, DIR_UP, 1780.0, 260.0, W, H), Some(8));
        // Поперёк — можно уйти посмотреть карты
        assert!(step(Stage::Choose, &b, DIR_LEFT, 1780.0, 130.0, W, H).is_some());
    }

    #[test]
    fn cancel_is_the_last_resort() {
        // Окно: карта без подсветки и «Отмена»
        let mut b = vec![c(700.0, 560.0, Class::Card, 0), c(960.0, 200.0, Class::Action(1), 0)];
        assert_eq!(predict(Stage::Choose, &b, 900.0, 300.0, false), Some(0));
        b.remove(0);
        assert_eq!(predict(Stage::Choose, &b, 900.0, 300.0, false), Some(0));
        // Цель выбрана, «Готово» второстепенного цвета — всё равно подтверждаем
        let b = vec![
            c(700.0, 560.0, Class::Card, HL_SELECTED),
            c(800.0, 200.0, Class::Action(1), 0),
            c(1100.0, 200.0, Class::Action(2), 0),
        ];
        assert_eq!(predict(Stage::Choose, &b, 700.0, 560.0, false), Some(2));
    }

    #[test]
    fn scry_starts_on_the_card() {
        let b = vec![c(900.0, 560.0, Class::Card, 0), c(960.0, 200.0, Class::Action(4), 0)];
        assert_eq!(predict(Stage::Arrange, &b, 960.0, 200.0, false), Some(0));
        assert_eq!(step(Stage::Arrange, &b, DIR_DOWN, 900.0, 560.0, W, H), Some(1));
    }

    #[test]
    fn nothing_to_play_goes_to_turn_button() {
        // Горит только «станция» на столе, рамка осталась на ней с прошлого хода
        let b = board([0, 0, HL_HOT, 0, 0, 0, 0, 0]);
        assert_eq!(predict(Stage::Actions, &b, 700.0, 420.0, false), Some(8));
        // Игрок только что применил её способность — остаёмся, чтобы повторная A не передала ход
        assert_eq!(predict(Stage::Actions, &b, 700.0, 420.0, true), Some(2));
    }

    #[test]
    fn left_right_moves_only_between_usable_and_turn_button() {
        let b = board([0, 0, HL_HOT, 0, 0, 0, 0, 0]);
        for dir in [DIR_LEFT, DIR_RIGHT] {
            assert_eq!(step(Stage::Actions, &b, dir, 1780.0, 130.0, W, H), Some(2));
            assert_eq!(step(Stage::Actions, &b, dir, 700.0, 420.0, W, H), Some(8));
        }
        // Вверх/вниз по-прежнему ведёт к остальному
        assert!(step(Stage::Actions, &b, DIR_UP, 1780.0, 130.0, W, H).is_some());
        // С обычной карты листаем стол как раньше
        assert_eq!(step(Stage::Actions, &b, DIR_RIGHT, 700.0, 700.0, W, H), Some(5));
    }

    #[test]
    fn removal_spell_goes_to_enemy_even_if_own_creature_is_closer() {
        let b = board([0, 0, HL_COLD, HL_COLD, HL_HOT, HL_HOT, 0, 0]);
        assert_eq!(predict(Stage::Choose, &b, 800.0, 90.0, true), Some(4));
    }

    #[test]
    fn buff_goes_to_own_creature() {
        let b = board([0, 0, HL_HOT, HL_HOT, HL_COLD, HL_COLD, 0, 0]);
        assert_eq!(predict(Stage::Choose, &b, 950.0, 90.0, true), Some(3));
    }

    #[test]
    fn face_damage_can_focus_avatar() {
        let b = board([0, 0, 0, 0, 0, 0, HL_COLD, HL_HOT]);
        assert_eq!(predict(Stage::Choose, &b, 800.0, 90.0, true), Some(7));
    }

    #[test]
    fn only_cold_targets_are_still_offered() {
        let b = board([0, 0, HL_COLD, 0, 0, 0, 0, 0]);
        assert_eq!(predict(Stage::Choose, &b, 800.0, 90.0, true), Some(2));
    }

    #[test]
    fn attackers_advance_then_confirm() {
        let b = board([0, 0, HL_SELECTED, HL_HOT, 0, 0, 0, 0]);
        assert_eq!(predict(Stage::Choose, &b, 700.0, 420.0, true), Some(3));
        let b = board([0, 0, HL_SELECTED, HL_SELECTED, 0, 0, 0, 0]);
        assert_eq!(predict(Stage::Choose, &b, 1000.0, 420.0, true), Some(8));
    }

    #[test]
    fn main_phase_prefers_playable_hand_then_pass_button() {
        let b = board([0, HL_HOT, HL_HOT, 0, 0, 0, 0, 0]);
        assert_eq!(predict(Stage::Actions, &b, 1300.0, 90.0, true), Some(1));
        let b = board([0; 8]);
        assert_eq!(predict(Stage::Actions, &b, 800.0, 90.0, true), Some(8));
    }

    #[test]
    fn play_options_window_prefers_card_over_cancel() {
        let b = vec![
            c(960.0, 160.0, Class::Action(4), 0),
            c(700.0, 560.0, Class::Card, HL_HOT),
            c(1200.0, 560.0, Class::Card, HL_HOT),
        ];
        assert_eq!(predict(Stage::Actions, &b, 960.0, 90.0, true), Some(2));
        // Пустая рука на обычном столе — это не окно: предлагаем кнопку хода
        let empty: Vec<Cand> = board([0, 0, HL_HOT, 0, 0, 0, 0, 0]).split_off(2);
        assert_eq!(predict(Stage::Actions, &empty, 700.0, 90.0, true), Some(6));
    }

    #[test]
    fn hints_match_what_the_button_will_do() {
        let b = board([HL_HOT, 0, HL_HOT, HL_SELECTED, 0, 0, 0, HL_HOT]);
        assert_eq!(hint(Stage::Actions, &b[0]), 1);
        assert_eq!(hint(Stage::Actions, &b[1]), 2);
        assert_eq!(hint(Stage::Actions, &b[2]), 7);
        assert_eq!(hint(Stage::Choose, &b[2]), 3);
        assert_eq!(hint(Stage::Choose, &b[3]), 4);
        assert_eq!(hint(Stage::Choose, &b[7]), 6);
        assert_eq!(hint(Stage::Idle, &b[0]), 2);
        assert_eq!(hint(Stage::Actions, &b[8]), 5);
    }

    #[test]
    fn never_auto_focuses_secondary_button_or_acts_when_idle() {
        let mut b = board([0; 8]);
        b[8].class = Class::Action(2);
        assert_eq!(predict(Stage::Actions, &b, 800.0, 90.0, true), None);
        assert_eq!(predict(Stage::Idle, &board([HL_HOT; 8]), 800.0, 90.0, true), None);
    }

    #[test]
    fn stepping_while_targeting_skips_illegal_cards() {
        let b = board([0, 0, 0, 0, HL_HOT, HL_HOT, 0, 0]);
        // Из руки вверх — сразу на существо соперника, мимо своих
        assert_eq!(step(Stage::Choose, &b, DIR_UP, 800.0, 90.0, W, H), Some(4));
        assert_eq!(step(Stage::Choose, &b, DIR_RIGHT, 700.0, 700.0, W, H), Some(5));
    }

    #[test]
    fn left_right_reaches_every_legal_target() {
        let b = board([0, 0, HL_HOT, 0, 0, HL_HOT, 0, HL_HOT]);
        for dir in [DIR_LEFT, DIR_RIGHT] {
            let (mut x, mut y) = (700.0, 420.0);
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..12 {
                let i = step(Stage::Choose, &b, dir, x, y, W, H).unwrap();
                assert!(b[i].hl == HL_HOT || matches!(b[i].class, Class::Action(_)), "лишняя цель {i}");
                seen.insert(i);
                (x, y) = (b[i].x, b[i].y);
            }
            assert!(seen.is_superset(&[2, 5, 7, 8].into()), "{dir}: {seen:?}");
        }
    }

    #[test]
    fn hand_lists_playable_cards_first_then_the_rest() {
        let hot = [0, HL_HOT, 0, HL_HOT, HL_HOT, 0];
        let mut b: Vec<Cand> =
            hot.iter().enumerate().map(|(i, &h)| c(500.0 + 120.0 * i as f32, 90.0, Class::Card, h)).collect();
        b.push(c(1780.0, 130.0, Class::Action(4), 0));
        assert_eq!(hand_step(&b, DIR_RIGHT, b[1].x), Some(3));
        assert_eq!(hand_step(&b, DIR_RIGHT, b[3].x), Some(4));
        assert_eq!(hand_step(&b, DIR_RIGHT, b[4].x), Some(6)); // кнопка хода
        assert_eq!(hand_step(&b, DIR_LEFT, b[4].x), Some(3));
        assert_eq!(hand_step(&b, DIR_LEFT, b[3].x), Some(1));
        // Остальные карты тоже доступны, и из них есть путь обратно к разыгрываемым
        assert_eq!(hand_step(&b, DIR_LEFT, b[1].x), Some(5));
        assert_eq!(hand_step(&b, DIR_RIGHT, b[0].x), Some(2));
        assert_eq!(hand_step(&b, DIR_RIGHT, b[5].x), Some(1));
        // Разыграть нечего — рука листается подряд
        b.iter_mut().for_each(|c| c.hl = 0);
        assert_eq!(hand_step(&b, DIR_RIGHT, b[1].x), None);
    }

    #[test]
    fn hand_table_switch_prefers_usable_cards() {
        let b = board([0, HL_HOT, 0, HL_HOT, HL_HOT, 0, 0, 0]);
        assert_eq!(nearest_usable(&b, true, H * 0.62, 800.0), Some(1));
        assert_eq!(nearest_usable(&b, false, H * 0.62, 700.0), Some(3)); // карта соперника (4) не подходит
        assert_eq!(nearest_usable(&board([0; 8]), true, H * 0.62, 800.0), None);
    }

    #[test]
    fn main_phase_steps_to_usable_permanent_first() {
        let b = board([0, 0, 0, HL_HOT, 0, 0, 0, 0]);
        // Вверх из руки — на существо со способностью, хотя обычное ближе
        assert_eq!(step(Stage::Actions, &b, DIR_UP, 800.0, 90.0, W, H), Some(3));
        // Без подсветки — просто ближайшая карта, соседняя карта важнее далёкой кнопки
        let b = board([0; 8]);
        assert_eq!(step(Stage::Actions, &b, DIR_UP, 800.0, 90.0, W, H), Some(2));
        assert_eq!(step(Stage::Actions, &b, DIR_RIGHT, 700.0, 420.0, W, H), Some(3));
    }

    #[test]
    fn phase_stops_are_skipped_but_reachable() {
        let b = board([0; 8]);
        // Вправо от карты руки — к кнопке хода, а не к стопу фазы
        assert_eq!(step(Stage::Actions, &b, DIR_RIGHT, 950.0, 90.0, W, H), Some(8));
        // Если важного в эту сторону нет — второстепенное доступно
        let only = vec![c(500.0, 500.0, Class::Card, 0), c(900.0, 500.0, Class::Minor, 0)];
        assert_eq!(step(Stage::Actions, &only, DIR_RIGHT, 500.0, 500.0, W, H), Some(1));
    }

    #[test]
    fn choice_window_without_highlights_allows_unknown_buttons() {
        let b = vec![c(500.0, 500.0, Class::Other, 0), c(700.0, 500.0, Class::Other, 0)];
        assert_eq!(step(Stage::Choose, &b, DIR_RIGHT, 500.0, 500.0, W, H), Some(1));
    }

    #[test]
    fn disabled_button_is_not_predicted() {
        assert_eq!(button_prio(1, 1, false, false), 0);
        let mut b = board([0; 8]);
        b[8].class = Class::Action(0);
        assert_eq!(best_action(&b, 3), None);
    }
}
