//! Playback queue model.
//!
//! Two lists cooperate:
//! * the **queue**: tracks the user explicitly lined up (Add to queue, Play
//!   next, drag & drop). Played entries stay in place behind a cursor so the
//!   queue can be repeated; the same track may appear many times.
//! * the **source**: a snapshot of the list the user started playback from
//!   (a folder, playlist, search result ...).
//!
//! Queue entries always take priority. When the queue has nothing left the
//! configured end behaviour applies (stop / continue source / repeat source),
//! unless repeat mode is "queue". Shuffle keeps the original order so turning
//! it off restores it exactly.
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub file_id: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct List {
    pub items: Vec<Entry>,
    /// Shuffled play order (entry ids) while shuffle is on.
    pub shuffled: Option<Vec<u64>>,
    /// Entry id most recently started from this list.
    pub cur: Option<u64>,
    /// Play-order index where `cur` was (used when `cur` is removed).
    pub cur_hint: usize,
}

impl List {
    pub fn order(&self) -> Vec<Entry> {
        match &self.shuffled {
            Some(o) => o.iter().filter_map(|id| self.items.iter().find(|e| e.id == *id).copied()).collect(),
            None => self.items.clone(),
        }
    }

    fn cur_index(&self, order: &[Entry]) -> Option<usize> {
        self.cur.and_then(|c| order.iter().position(|e| e.id == c))
    }

    /// Index in play order of the next entry to play.
    pub fn next_index(&self) -> usize {
        let o = self.order();
        match self.cur_index(&o) {
            Some(i) => i + 1,
            None if self.cur.is_some() => self.cur_hint,
            None => 0,
        }
    }

    pub fn remaining(&self) -> usize {
        self.order().len().saturating_sub(self.next_index())
    }

    pub fn set_cur(&mut self, id: u64) {
        self.cur = Some(id);
        self.cur_hint = self.order().iter().position(|e| e.id == id).unwrap_or(0);
    }

    pub fn set_shuffle(&mut self, on: bool, rng: &mut impl rand::Rng) {
        if on {
            let mut rest: Vec<u64> = self.items.iter().map(|e| e.id).filter(|id| Some(*id) != self.cur).collect();
            rest.shuffle(rng);
            let mut o = vec![];
            if let Some(c) = self.cur {
                if self.items.iter().any(|e| e.id == c) {
                    o.push(c);
                }
            }
            o.extend(rest);
            self.shuffled = Some(o);
        } else {
            self.shuffled = None;
        }
        if let Some(c) = self.cur {
            self.cur_hint = self.order().iter().position(|e| e.id == c).unwrap_or(0);
        }
    }

    pub fn remove(&mut self, ids: &[u64]) {
        // keep the hint pointing at the right place
        let o = self.order();
        let ci = self.cur_index(&o);
        if let Some(ci) = ci {
            let removed_before = o[..ci].iter().filter(|e| ids.contains(&e.id)).count();
            self.cur_hint = ci - removed_before;
            if ids.contains(&o[ci].id) {
                // current entry removed: next = the entry that followed it
                self.cur_hint = ci - removed_before;
            }
        }
        self.items.retain(|e| !ids.contains(&e.id));
        if let Some(s) = &mut self.shuffled {
            s.retain(|id| !ids.contains(id));
        }
        if let Some(c) = self.cur {
            if let Some(ci) = self.order().iter().position(|e| e.id == c) {
                self.cur_hint = ci;
            } else if ci.is_some() {
                // removed: make next_index() return the hint
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    Off,
    Queue,
    Track,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum EndBehavior {
    Stop,
    ContinueSource,
    RepeatSource,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Queue,
    Source,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Queue {
    pub queue: List,
    pub source: List,
    pub source_label: String,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub end: EndBehavior,
    /// What is currently playing (origin list + entry id + file id).
    pub now: Option<(Origin, Entry)>,
    next_id: u64,
}

impl Default for Queue {
    fn default() -> Self {
        Queue {
            queue: List::default(),
            source: List::default(),
            source_label: String::new(),
            shuffle: false,
            repeat: Repeat::Off,
            end: EndBehavior::ContinueSource,
            now: None,
            next_id: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pick {
    pub origin: Origin,
    pub entry: Entry,
}

impl Queue {
    fn new_entries(&mut self, files: &[i64]) -> Vec<Entry> {
        files
            .iter()
            .map(|f| {
                let e = Entry { id: self.next_id, file_id: *f };
                self.next_id += 1;
                e
            })
            .collect()
    }

    /// Replace the source and return the entry to start with.
    pub fn set_source(&mut self, label: &str, files: &[i64], start: usize) -> Option<Pick> {
        let items = self.new_entries(files);
        let start_entry = items.get(start.min(items.len().saturating_sub(1))).copied();
        self.source = List { items, ..Default::default() };
        self.source_label = label.to_string();
        if let Some(e) = start_entry {
            self.source.cur = Some(e.id);
        }
        if self.shuffle {
            self.source.set_shuffle(true, &mut rand::thread_rng());
        }
        start_entry.map(|e| Pick { origin: Origin::Source, entry: e })
    }

    /// Discards the whole queue (and source) and fills it with `files`.
    ///
    /// * `start = Some(i)`: `files[i]` plays first. With shuffle on it is put
    ///   at the front and the rest is shuffled behind it; with shuffle off the
    ///   list keeps its order and playback starts at `i`.
    /// * `start = None`: the whole list follows the shuffle setting (original
    ///   order, or completely shuffled).
    /// * `shuffle = Some(on)` switches the shuffle mode first.
    pub fn replace(&mut self, label: &str, files: &[i64], start: Option<usize>, shuffle: Option<bool>) -> Option<Pick> {
        if let Some(on) = shuffle {
            self.shuffle = on;
        }
        self.queue = List::default();
        self.source = List::default();
        self.source_label = label.to_string();
        let items = self.new_entries(files);
        if items.is_empty() {
            return None;
        }
        let first = start.map(|i| items[i.min(items.len() - 1)]);
        self.queue.items = items;
        self.queue.cur = first.map(|e| e.id);
        if self.shuffle {
            self.queue.set_shuffle(true, &mut rand::thread_rng());
        }
        let entry = first.unwrap_or_else(|| self.queue.order()[0]);
        Some(Pick { origin: Origin::Queue, entry })
    }

    /// Makes sure the queue has a shuffled order whenever shuffle is on
    /// (an emptied queue loses it).
    fn ensure_shuffle_order(&mut self) {
        if self.shuffle && self.queue.shuffled.is_none() {
            self.queue.shuffled = Some(self.queue.items.iter().map(|e| e.id).collect());
        }
    }

    /// Adds tracks to the existing queue: right after the current track
    /// (`play_next`) or at the very end. With shuffle on, the added tracks are
    /// shuffled among themselves; the rest of the queue is not touched.
    pub fn add(&mut self, files: &[i64], play_next: bool) -> Vec<u64> {
        self.ensure_shuffle_order();
        let entries = self.new_entries(files);
        let ids: Vec<u64> = entries.iter().map(|e| e.id).collect();
        let mut play_ids = ids.clone();
        if self.shuffle {
            play_ids.shuffle(&mut rand::thread_rng());
        }
        if play_next {
            // directly after what's playing now (or at the next position)
            let pos_items = match self.queue.cur.and_then(|c| self.queue.items.iter().position(|e| e.id == c)) {
                Some(i) => i + 1,
                None => self.queue.next_index_items(),
            };
            for (k, e) in entries.iter().enumerate() {
                self.queue.items.insert((pos_items + k).min(self.queue.items.len()), *e);
            }
            let ni = self.queue.next_index();
            if let Some(s) = &mut self.queue.shuffled {
                let base = ni.min(s.len());
                for (k, id) in play_ids.iter().enumerate() {
                    s.insert(base + k, *id);
                }
            }
        } else {
            self.queue.items.extend(entries.iter().copied());
            if let Some(s) = &mut self.queue.shuffled {
                s.extend(play_ids.iter().copied());
            }
        }
        ids
    }

    pub fn remove(&mut self, ids: &[u64]) {
        self.queue.remove(ids);
    }

    /// Move entries (in play order) so they start at `to` (index in play order before removal).
    pub fn move_entries(&mut self, ids: &[u64], to: usize) {
        let order = self.queue.order();
        let moving: Vec<u64> = order.iter().filter(|e| ids.contains(&e.id)).map(|e| e.id).collect();
        let before = order[..to.min(order.len())].iter().filter(|e| ids.contains(&e.id)).count();
        let mut rest: Vec<u64> = order.iter().map(|e| e.id).filter(|id| !ids.contains(id)).collect();
        let at = (to - before).min(rest.len());
        for (k, id) in moving.iter().enumerate() {
            rest.insert(at + k, *id);
        }
        if self.queue.shuffled.is_some() {
            self.queue.shuffled = Some(rest);
        } else {
            let items: Vec<Entry> =
                rest.iter().filter_map(|id| self.queue.items.iter().find(|e| e.id == *id).copied()).collect();
            self.queue.items = items;
        }
        if let Some(c) = self.queue.cur {
            self.queue.cur_hint = self.queue.order().iter().position(|e| e.id == c).unwrap_or(self.queue.cur_hint);
        }
    }

    /// Puts the queue into the play order given by `ids`. Entries that are not
    /// named (added in the meantime) keep their order behind the named ones.
    pub fn set_order(&mut self, ids: &[u64]) {
        let order = self.queue.order();
        let mut next: Vec<u64> = vec![];
        for id in ids {
            if order.iter().any(|e| e.id == *id) && !next.contains(id) {
                next.push(*id);
            }
        }
        next.extend(order.iter().map(|e| e.id).filter(|id| !ids.contains(id)));
        if self.queue.shuffled.is_some() {
            self.queue.shuffled = Some(next);
        } else {
            self.queue.items = next.iter().filter_map(|id| order.iter().find(|e| e.id == *id).copied()).collect();
        }
        if let Some(c) = self.queue.cur {
            self.queue.cur_hint = self.queue.order().iter().position(|e| e.id == c).unwrap_or(self.queue.cur_hint);
        }
    }

    pub fn clear(&mut self) {
        self.queue = List::default();
    }

    /// Removes entries that were already played (before the cursor).
    pub fn clear_played(&mut self) {
        let o = self.queue.order();
        let ni = self.queue.next_index().min(o.len());
        let playing = self.now.filter(|n| n.0 == Origin::Queue).map(|n| n.1.id);
        let ids: Vec<u64> = o[..ni].iter().map(|e| e.id).filter(|id| Some(*id) != playing).collect();
        self.queue.remove(&ids);
    }

    pub fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        let mut rng = rand::thread_rng();
        self.queue.set_shuffle(on, &mut rng);
        self.source.set_shuffle(on, &mut rng);
    }

    /// Decide what plays after the current track. Does not change state.
    pub fn peek_next(&self, manual: bool) -> Option<Pick> {
        if !manual && self.repeat == Repeat::Track {
            if let Some((o, e)) = self.now {
                return Some(Pick { origin: o, entry: e });
            }
        }
        let qo = self.queue.order();
        let qi = self.queue.next_index();
        if qi < qo.len() {
            return Some(Pick { origin: Origin::Queue, entry: qo[qi] });
        }
        if self.repeat == Repeat::Queue && !qo.is_empty() {
            return Some(Pick { origin: Origin::Queue, entry: qo[0] });
        }
        let so = self.source.order();
        if so.is_empty() {
            return None;
        }
        // the source resumes after the last source track that played
        let si = self.source.next_index();
        let queue_was_used = !qo.is_empty();
        match self.end {
            EndBehavior::Stop if queue_was_used => None,
            EndBehavior::Stop | EndBehavior::ContinueSource => so.get(si).map(|e| Pick { origin: Origin::Source, entry: *e }),
            EndBehavior::RepeatSource => {
                Some(Pick { origin: Origin::Source, entry: *so.get(si).unwrap_or(&so[0]) })
            }
        }
    }

    pub fn peek_prev(&self) -> Option<Pick> {
        let (origin, e) = self.now?;
        let list = if origin == Origin::Queue { &self.queue } else { &self.source };
        let o = list.order();
        let i = o.iter().position(|x| x.id == e.id)?;
        if i > 0 {
            return Some(Pick { origin, entry: o[i - 1] });
        }
        None
    }

    /// Mark a pick as started.
    pub fn commit(&mut self, p: Pick) {
        match p.origin {
            Origin::Queue => self.queue.set_cur(p.entry.id),
            Origin::Source => self.source.set_cur(p.entry.id),
        }
        self.now = Some((p.origin, p.entry));
    }

    pub fn find(&self, origin: Origin, id: u64) -> Option<Pick> {
        let l = if origin == Origin::Queue { &self.queue } else { &self.source };
        l.items.iter().find(|e| e.id == id).map(|e| Pick { origin, entry: *e })
    }
}

impl List {
    /// Index in `items` (canonical order) where "next" insertion should happen.
    fn next_index_items(&self) -> usize {
        let o = self.order();
        let ni = self.next_index();
        match o.get(ni) {
            Some(e) => self.items.iter().position(|x| x.id == e.id).unwrap_or(self.items.len()),
            None => self.items.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(q: &List) -> Vec<i64> {
        q.order().iter().map(|e| e.file_id).collect()
    }

    #[test]
    fn queue_takes_priority_then_source_continues() {
        let mut q = Queue::default();
        let p = q.set_source("folder", &[10, 11, 12], 0).unwrap();
        q.commit(p);
        q.add(&[99], false);
        let n = q.peek_next(false).unwrap();
        assert_eq!(n.entry.file_id, 99);
        q.commit(n);
        let n = q.peek_next(false).unwrap();
        assert_eq!(n.entry.file_id, 11, "back to the source after the queue");
    }

    #[test]
    fn play_next_and_duplicates() {
        let mut q = Queue::default();
        q.add(&[1, 2, 3], false);
        let p = q.peek_next(false).unwrap();
        q.commit(p);
        q.add(&[7, 7], true);
        assert_eq!(files(&q.queue), vec![1, 7, 7, 2, 3]);
    }

    #[test]
    fn set_order_keeps_current_and_unknown_entries() {
        for shuffle in [false, true] {
            let mut q = Queue::default();
            q.shuffle = shuffle;
            let ids = q.add(&[1, 2, 3, 4], false);
            let p = q.find(Origin::Queue, ids[1]).unwrap();
            q.commit(p);
            q.set_order(&[ids[3], ids[1], ids[0], 999]);
            assert_eq!(files(&q.queue), vec![4, 2, 1, 3]);
            assert_eq!(q.peek_next(false).unwrap().entry.file_id, 1);
            assert_eq!(q.queue.items.len(), 4);
        }
    }

    #[test]
    fn removing_current_keeps_position() {
        let mut q = Queue::default();
        let ids = q.add(&[1, 2, 3], false);
        let p = q.peek_next(false).unwrap();
        q.commit(p);
        let p = q.peek_next(false).unwrap();
        q.commit(p); // playing 2
        q.remove(&[ids[1]]);
        assert_eq!(q.peek_next(false).unwrap().entry.file_id, 3);
    }

    #[test]
    fn shuffle_restores_original_order() {
        let mut q = Queue::default();
        q.add(&(1..=50).collect::<Vec<_>>(), false);
        q.set_shuffle(true);
        assert_ne!(files(&q.queue), (1..=50).collect::<Vec<_>>());
        q.set_shuffle(false);
        assert_eq!(files(&q.queue), (1..=50).collect::<Vec<_>>());
    }

    #[test]
    fn repeat_queue_and_end_behaviour() {
        let mut q = Queue::default();
        q.add(&[1, 2], false);
        for _ in 0..2 {
            let p = q.peek_next(false).unwrap();
            q.commit(p);
        }
        q.end = EndBehavior::Stop;
        assert!(q.peek_next(false).is_none());
        q.repeat = Repeat::Queue;
        assert_eq!(q.peek_next(false).unwrap().entry.file_id, 1);
        q.repeat = Repeat::Track;
        assert_eq!(q.peek_next(false).unwrap().entry.file_id, 2);
        // a manual skip ignores repeat-track; the queue is finished and end = stop
        assert!(q.peek_next(true).is_none());
    }

    #[test]
    fn move_entries_reorders() {
        let mut q = Queue::default();
        let ids = q.add(&[1, 2, 3, 4], false);
        q.move_entries(&[ids[3]], 0);
        assert_eq!(files(&q.queue), vec![4, 1, 2, 3]);
        q.move_entries(&[ids[0]], 4);
        assert_eq!(files(&q.queue), vec![4, 2, 3, 1]);
    }

    #[test]
    fn replace_discards_queue_and_source() {
        let mut q = Queue::default();
        q.set_source("old", &[50, 51], 0);
        q.add(&[60, 61], false);
        let p = q.replace("new", &[1, 2, 3, 4], Some(2), Some(false)).unwrap();
        q.commit(p);
        assert_eq!(p.entry.file_id, 3);
        assert_eq!(files(&q.queue), vec![1, 2, 3, 4]);
        assert!(q.source.items.is_empty());
        assert_eq!(q.peek_next(false).unwrap().entry.file_id, 4);
        q.commit(q.peek_next(false).unwrap());
        assert!(q.peek_next(false).is_none(), "nothing from the old queue/source");
    }

    #[test]
    fn replace_shuffled_keeps_clicked_track_first() {
        let mut q = Queue::default();
        let all: Vec<i64> = (1..=40).collect();
        let p = q.replace("f", &all, Some(9), Some(true)).unwrap();
        q.commit(p);
        assert!(q.shuffle);
        assert_eq!(p.entry.file_id, 10);
        let order = files(&q.queue);
        assert_eq!(order[0], 10);
        assert_ne!(order, all);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, all);
        // shuffle on without a start: a random first track
        let p = q.replace("f", &all, None, None).unwrap();
        assert_eq!(q.queue.order()[0].id, p.entry.id);
        // play (unshuffled) turns shuffle off and keeps the order
        let p = q.replace("f", &all, None, Some(false)).unwrap();
        assert!(!q.shuffle);
        assert_eq!(p.entry.file_id, 1);
        assert_eq!(files(&q.queue), all);
    }

    #[test]
    fn add_to_queue_appends_at_the_end_even_when_shuffled() {
        let mut q = Queue::default();
        let p = q.replace("f", &(1..=10).collect::<Vec<_>>(), Some(0), Some(true)).unwrap();
        q.commit(p);
        let before = files(&q.queue);
        q.add(&(100..110).collect::<Vec<_>>(), false);
        let after = files(&q.queue);
        assert_eq!(&after[..10], &before[..]);
        let mut tail = after[10..].to_vec();
        tail.sort();
        assert_eq!(tail, (100..110).collect::<Vec<_>>());
        // play next goes right after the current track
        q.add(&[7], true);
        assert_eq!(files(&q.queue)[1], 7);
        assert_eq!(q.peek_next(false).unwrap().entry.file_id, 7);
    }

    #[test]
    fn add_after_clear_with_shuffle_on() {
        let mut q = Queue::default();
        q.set_shuffle(true);
        q.clear();
        q.add(&[1, 2, 3], false);
        assert_eq!(q.queue.order().len(), 3);
    }
}
