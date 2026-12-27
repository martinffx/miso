//! Runs of identical consecutive tool calls inside one Assistant Turn's projected blocks.

use super::block::{
    AssistantBlockStreaming, BadgeTone, ItemCard, ItemKind, ProjectedAssistantBlock, RenderBlock,
    Repeat,
};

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

fn set_stable(block: &mut ProjectedAssistantBlock, stable: bool) {
    block.streaming = AssistantBlockStreaming::ItemCard {
        stable_while_streaming: stable,
    };
}

fn is_stable(block: &ProjectedAssistantBlock) -> bool {
    matches!(
        block.streaming,
        AssistantBlockStreaming::ItemCard {
            stable_while_streaming: true
        }
    )
}

/// Marks each run of two or more identical calls: every card but the last is `Folded`, the last
/// carries the count and the worst tone. A trailing tool card is never stable while its turn
/// streams, because an identical call can still extend its run, and a run is stable only when
/// its last card is: Normal draws the run at that card, so no earlier card may commit alone.
pub(super) fn mark_runs(blocks: &mut [ProjectedAssistantBlock]) {
    if let Some(last) = blocks.last_mut().filter(|block| call_key(block).is_some()) {
        set_stable(last, false);
    }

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
            let mut stable = true;
            for block in blocks[start..end].iter_mut().rev() {
                stable &= is_stable(block);
                set_stable(block, stable);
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
