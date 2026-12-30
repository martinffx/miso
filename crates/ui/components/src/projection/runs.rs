//! Runs of identical consecutive tool calls inside one Assistant Turn's projected blocks.

use super::block::{BadgeTone, ItemCard, ItemKind, ProjectedAssistantBlock, RenderBlock, Repeat};

/// Title prefix of a Skill receipt, which never joins a run.
pub(super) const SKILL_TITLE_PREFIX: &str = "Skill ";

/// The calls two cards must share to be one run: tool cards only, so Thinking, Answer, question
/// and skill blocks break a run.
fn call_key(block: &ProjectedAssistantBlock) -> Option<(&str, Option<&str>)> {
    match &block.block {
        RenderBlock::ItemCard(card)
            if card.badge.is_some()
                && !matches!(card.kind, ItemKind::Thinking | ItemKind::Question)
                && !card.title.starts_with(SKILL_TITLE_PREFIX) =>
        {
            Some((card.title.as_str(), card.summary.as_deref()))
        }
        _ => None,
    }
}

fn card_mut(block: &mut ProjectedAssistantBlock) -> Option<&mut ItemCard> {
    match &mut block.block {
        RenderBlock::ItemCard(card) => Some(card),
        _ => None,
    }
}

fn severity(tone: BadgeTone) -> u8 {
    match tone {
        BadgeTone::Bad => 2,
        BadgeTone::Warn | BadgeTone::Info => 1,
        _ => 0,
    }
}

/// Marks each run of two or more identical calls: every card but the last is `Folded`, the last
/// carries the count and the worst tone.
pub(super) fn mark_runs(blocks: &mut [ProjectedAssistantBlock]) {
    let mut start = 0;
    while start < blocks.len() {
        let Some(key) = call_key(&blocks[start]) else {
            start += 1;
            continue;
        };
        let end = start
            + blocks[start..]
                .iter()
                .take_while(|block| call_key(block) == Some(key))
                .count();
        if end - start >= 2 {
            let mut tone = BadgeTone::Ok;
            for block in blocks[start..end].iter_mut() {
                if let Some(card) = card_mut(block) {
                    card.repeat = Repeat::Folded;
                    if let Some(badge) = &card.badge
                        && severity(badge.tone) >= severity(tone)
                    {
                        tone = badge.tone;
                    }
                }
            }
            if let Some(card) = card_mut(&mut blocks[end - 1]) {
                card.repeat = Repeat::Last {
                    count: end - start,
                    tone,
                };
            }
        }
        start = end;
    }
}
