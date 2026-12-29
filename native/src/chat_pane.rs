//! One conversation: banners, transcript, pending cards; what is below them is the [`Composer`].

use std::{
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use baton_model::{
    Attachment, Changes, ChatItem, is_delivered_tag, is_generated_image, ItemChange, Kept, NoticeTone, Session,
    TaskInfo, Turn, group_turns, regroup_from, session_key,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, ElementExt as _, Icon, Sizable as _, Theme,
    clipboard::Clipboard,
    h_flex,
    input::Escape,
    message_scroller::{MessageScroller, MessageScrollerState},
    scroll::ScrollableElement as _,
    spinner::Spinner,
    text::{TextView, TextViewState, TextViewStyle},
    v_flex,
};
use gpui_kit_assets::IconName;

use crate::{
    chat_banners::ChatBanners,
    folder_banners::FolderBanners,
    chat_heights::{ChatHeights, Jump, RowContext},
    chat_links::{self, ChatMarkdownHooks, ImagePending, LocalImageKey, OpenFile, MAX_IMAGE_HEIGHT},
    chat_rows::{Row, difference, tasks_by_turn, turn_rows},
    chat_tool::{
        Details, ToolHost, ToolImage, chevron, details, duration_label, has_details, render_image,
        render_plan_entries, thought_line, tool_images, tool_row,
    },
    code::{Doc, Place},
    composer::{Composer, DROP_AREA, Sent},
    pending::PendingCards,
    store::{Store, StoreEvent},
    task_card::{CardEvent, TaskCard},
    theme::{self, text, tokens},
};

/// Width of the text column, matching Pro mode's `820px - 2 * 28px` padding.
pub const COLUMN: f32 = 764.;

/// Parsed markdown of one item. Kept once made: a text view parses more than 4 KB in the background, so
/// building it on scroll would show an empty row first.
struct Markdown {
    state: Entity<TextViewState>,
    /// How much of the item's text it holds.
    len: usize,
}

type CachedImages = Rc<Vec<(Option<ToolImage>, SharedString)>>;

/// How long a message is highlighted after the search went to it.
const FLASH: Duration = Duration::from_millis(1600);

/// Between two rounds of reading a long conversation for its scrollbar.
const ESTIMATE_PAUSE: Duration = Duration::from_millis(4);

/// A file of a task, tool call, or chat link was clicked.
pub struct OpenDiff(pub Doc, pub Option<Place>);

impl EventEmitter<OpenDiff> for ChatPane {}

/// Spins the atom icon and ticks the elapsed time on its own so the transcript doesn't redraw with it.
struct RunningHead {
    started: Option<u64>,
    _timer: Option<Task<()>>,
}

impl RunningHead {
    fn new(started: Option<u64>, cx: &mut Context<Self>) -> Self {
        let _timer = started.map(|started| {
            cx.spawn(async move |this, cx| {
                loop {
                    let wait = if now_ms().saturating_sub(started) < 60_000 {
                        Duration::from_millis(100)
                    } else {
                        Duration::from_secs(1)
                    };
                    cx.background_executor().timer(wait).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            })
        });
        Self { started, _timer }
    }
}

impl Render for RunningHead {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let label = match self.started {
            Some(started) => t!("Working · {duration}", duration = duration_label(now_ms().saturating_sub(started))),
            None => t!("Working").into(),
        };
        h_flex()
            .items_center()
            .gap(px(8.))
            .child(
                Icon::new(IconName::Atom)
                    .size(px(15.))
                    .flex_none()
                    .text_color(t.accent)
                    .with_animation(
                        "running-atom",
                        Animation::new(Duration::from_millis(2400))
                            .repeat()
                            .with_easing(linear)
                            .with_max_fps(30.),
                        |icon, delta| icon.transform(Transformation::rotate(percentage(delta))),
                    ),
            )
            .child(div().flex_none().child(label))
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

pub struct ChatPane {
    store: Entity<Store>,
    key: String,
    turns: Vec<Turn>,
    rows: Vec<Row>,
    /// How many items `turns` covers.
    items: usize,
    running: bool,
    /// Answers, process notes, briefs and compaction summaries that were on screen, by item.
    texts: HashMap<usize, Markdown>,
    /// What the user opened or closed: processes by turn key; steps, thoughts and summaries by item.
    open_turns: HashMap<String, bool>,
    open_items: HashMap<usize, bool>,
    /// Contents of expanded tool calls by item, and how often "Show more" was pressed.
    details: HashMap<usize, Rc<Details>>,
    /// Decoded generated images shown in folded turns, by item.
    images: HashMap<usize, CachedImages>,
    levels: HashMap<usize, usize>,
    /// The ids of the tasks under each turn, and the cards showing them by turn key. A card is kept
    /// so what the user opened in it survives scrolling.
    turn_tasks: Vec<Vec<String>>,
    cards: HashMap<String, (Entity<TaskCard>, Subscription)>,
    scroller: Entity<MessageScrollerState>,
    /// What the scrollbar goes by, and the task that goes on estimating rows not drawn yet.
    heights: ChatHeights,
    estimating: Option<Task<()>>,
    /// Items the list laid out before their text was parsed. It would go by that height once they are
    /// out of view.
    unparsed: HashMap<usize, Subscription>,
    /// Local images that were still loading when a row was rendered, by item index.
    pending_images: HashMap<usize, (Vec<LocalImageKey>, Option<Subscription>)>,
    pub(crate) composer: Entity<Composer>,
    /// Shown in the narrow card beside a document.
    docked: bool,
    /// The Escape being handled belongs to the input method.
    escape_composing: bool,
    pending: Entity<PendingCards>,
    pending_count: usize,
    pending_sub: Subscription,
    banners: Entity<ChatBanners>,
    folder_banners: Entity<FolderBanners>,
    /// Present only while the agent works; owns the icon animation and elapsed-time timer.
    running_head: Option<Entity<RunningHead>>,
    /// The item the search went to, while it is highlighted.
    flash: Option<(usize, Task<()>)>,
    font_sizes: (Pixels, Pixels),
    #[cfg(test)]
    pub renders: usize,
    _subscriptions: [Subscription; 3],
}

impl ChatPane {
    pub fn new(store: Entity<Store>, key: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(store.clone(), key.clone(), window, cx));
        let sent = cx.subscribe(&composer, |this, _, _: &Sent, cx| {
            this.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        });
        let changed = cx.subscribe_in(&store, window, |this, _, event, window, cx| {
            let StoreEvent::Changed(changes) = event;
            if !changes.beyond_logs() {
                return;
            }
            let renamed = this.store.read(cx).current_key(&this.key) != this.key;
            if renamed {
                this.follow_key(window, cx);
            }
            let own = changes.sessions.get(&this.key);
            let tasks = this.touches_tasks(changes, cx);
            let pending = changes.permissions_changed || changes.elicitations_changed;
            let global = changes.session_list_changed
                || changes.agents_changed
                || changes.workspaces_changed
                || changes.teams_changed;
            if !renamed && own.is_none() && !tasks && !pending && !global {
                return;
            }
            let items = own.map_or(ItemChange::None, |change| change.items);
            this.update_items(items, cx);
            if tasks {
                this.update_tasks(cx);
            }
            if pending {
                this.update_pending(cx);
            }
            cx.notify();
        });
        let fonts = cx.observe_global::<Theme>(|this, cx| {
            let now = (cx.theme().font_size, cx.theme().mono_font_size);
            if now != this.font_sizes {
                this.font_sizes = now;
                this.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
                cx.notify();
            }
        });
        let pending = cx.new(|cx| PendingCards::new(store.clone(), key.clone(), window, cx));
        let pending_sub = Self::observe_pending(&pending, cx);
        let mut this = Self {
            pending,
            pending_count: 0,
            pending_sub,
            banners: cx.new(|cx| ChatBanners::new(store.clone(), key.clone(), window, cx)),
            folder_banners: cx.new(|cx| FolderBanners::new(store.clone(), key.clone(), cx)),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            heights: ChatHeights::new(),
            estimating: None,
            unparsed: HashMap::new(),
            pending_images: HashMap::new(),
            store,
            key,
            turns: Vec::new(),
            rows: Vec::new(),
            items: 0,
            running: false,
            texts: HashMap::new(),
            open_turns: HashMap::new(),
            open_items: HashMap::new(),
            details: HashMap::new(),
            images: HashMap::new(),
            levels: HashMap::new(),
            turn_tasks: Vec::new(),
            cards: HashMap::new(),
            composer,
            docked: false,
            escape_composing: false,
            running_head: None,
            flash: None,
            font_sizes: (cx.theme().font_size, cx.theme().mono_font_size),
            #[cfg(test)]
            renders: 0,
            _subscriptions: [sent, changed, fonts],
        };
        this.update_items(ItemChange::None, cx);
        this.update_pending(cx);
        this
    }

    pub fn set_docked(&mut self, docked: bool, cx: &mut Context<Self>) {
        if docked != self.docked {
            self.docked = docked;
            self.composer.update(cx, |composer, cx| composer.set_docked(docked, cx));
            cx.notify();
        }
    }

    fn session<'a>(&self, cx: &'a App) -> Option<&'a Session> {
        self.store.read(cx).state.session(&self.key)
    }

    // ---- following the store ----

    /// The conversation may go on under a new key. The composer follows by itself.
    fn follow_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.store.read(cx).current_key(&self.key);
        if key != self.key {
            let key = key.to_owned();
            self.pending = cx.new(|cx| PendingCards::new(self.store.clone(), key.clone(), window, cx));
            self.pending_sub = Self::observe_pending(&self.pending, cx);
            self.pending_count = 0;
            self.banners = cx.new(|cx| ChatBanners::new(self.store.clone(), key.clone(), window, cx));
            self.folder_banners = cx.new(|cx| FolderBanners::new(self.store.clone(), key.clone(), cx));
            self.key = key;
            // The cards act for the conversation they were made for.
            self.cards.clear();
            self.turn_tasks.clear();
            self.update_tasks(cx);
            self.update_pending(cx);
        }
    }

    fn observe_pending(pending: &Entity<PendingCards>, cx: &mut Context<Self>) -> Subscription {
        cx.observe(pending, |this, _, cx| {
            if let Some(row) = this.rows.iter().position(|&row| row == Row::Pending) {
                this.remeasure(row, cx);
            }
        })
    }

    /// `(total, has_blocking)` requests belonging to this conversation. Late questions don't block.
    fn pending_counts(&self, cx: &App) -> (usize, bool) {
        let state = &self.store.read(cx).state;
        let here = |agent: &str, session: &str| session_key(agent, session) == self.key;
        let perms = state.permissions.iter().filter(|p| here(&p.agent_id, &p.session_id)).count();
        let (mut q_count, mut q_blocking) = (0, false);
        for q in state.elicitations.iter().filter(|q| here(&q.agent_id, &q.session_id)) {
            q_count += 1;
            q_blocking |= !q.late;
        }
        (perms + q_count, perms > 0 || q_blocking)
    }

    fn update_pending(&mut self, cx: &mut Context<Self>) {
        let (count, _) = self.pending_counts(cx);
        let prev = self.pending_count;
        self.pending_count = count;
        let first = if self.running { self.turns.len().saturating_sub(1) } else { self.turns.len() };
        self.sync_rows(first, cx);
        if count > 0
            && prev > 0
            && let Some(row) = self.rows.iter().position(|&row| row == Row::Pending)
        {
            self.remeasure(row, cx);
        }
        if count > prev {
            self.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        }
    }

    fn sync_running_head(&mut self, cx: &mut Context<Self>) {
        if !self.running {
            self.running_head = None;
            return;
        }
        let started = self.turns.last().and_then(|turn| {
            let session = self.session(cx)?;
            match turn.user_item(&session.items) {
                Some(ChatItem::User { started_at, .. } | ChatItem::Brief { started_at, .. }) => *started_at,
                _ => None,
            }
        });
        if self.running_head.as_ref().is_none_or(|head| head.read(cx).started != started) {
            self.running_head = Some(cx.new(|cx| RunningHead::new(started, cx)));
        }
    }

    /// Brings turns, texts and rows up to date after `change`.
    fn update_items(&mut self, change: ItemChange, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(session) = store.read(cx).state.session(&self.key) else { return };
        let running = session.busy;
        let count = session.items.len();
        let regroup_one = match change {
            ItemChange::One(ix) => session.items.get(ix).is_some_and(|item| {
                let turn = self.turns.partition_point(|turn| turn.end <= ix);
                self.turns.get(turn).is_some_and(|turn| match item {
                    ChatItem::Tool { .. } => {
                        let delivered = matches!(
                            turn.user_item(&session.items),
                            Some(ChatItem::User { tag: Some(tag), .. }) if is_delivered_tag(tag)
                        );
                        delivered || (is_generated_image(item) != turn.kept.contains(&Kept::Image(ix)))
                    }
                    ChatItem::Assistant { text, .. } if turn.answer != Some(ix) && turn.process.contains(&ix) => {
                        !text.trim().is_empty() != turn.kept.contains(&Kept::Text(ix))
                    }
                    _ => false,
                })
            }),
            _ => false,
        };
        let from = match change {
            // The common case while streaming: one item grew, the rows stay as they are.
            ItemChange::One(ix) if count == self.items && running == self.running && !regroup_one => {
                self.details.remove(&ix);
                self.images.remove(&ix);
                if let Some(row) = self.rows.iter().rposition(|&row| self.row_item(row) == Some(ix)) {
                    self.heights.changed(row);
                }
                return self.sync_text(ix, cx);
            }
            ItemChange::None if count == self.items && running == self.running => return,
            ItemChange::One(ix) | ItemChange::From(ix) => ix.min(self.items),
            ItemChange::None => self.items.min(count),
        };

        let last = self.turns.len().saturating_sub(1);
        let first_turn = self.turns.partition_point(|turn| turn.end <= from).min(last);
        if self.items == 0 {
            self.turns = group_turns(&session.items);
        } else {
            regroup_from(&session.items, &mut self.turns, from);
        }
        self.items = count;
        self.details.retain(|&ix, _| ix < from);
        self.images.retain(|&ix, _| ix < from);
        for ix in self.texts.keys().copied().filter(|&ix| ix >= from).collect::<Vec<_>>() {
            self.sync_text(ix, cx);
        }
        for ix in self.turns[first_turn..]
            .iter()
            .flat_map(|turn| {
                turn.replies
                    .iter()
                    .copied()
                    .chain(turn.kept.iter().filter_map(|&kept| match kept {
                        Kept::Text(ix) => Some(ix),
                        Kept::Image(_) => None,
                    }))
                    .chain(turn.answer)
            })
            .collect::<Vec<_>>()
        {
            self.text(ix, cx);
        }
        self.running = running;
        self.sync_running_head(cx);
        let regrouped = self.group_tasks(cx).unwrap_or(first_turn);
        self.sync_rows(first_turn.min(regrouped), cx);
        if regroup_one
            && let ItemChange::One(ix) = change
            && let Some(row) = self.rows.iter().rposition(|&row| self.row_item(row) == Some(ix))
        {
            self.heights.changed(row);
        }
    }

    // ---- task cards ----

    /// Whether `changes` can move or resize a task card.
    fn touches_tasks(&self, changes: &Changes, cx: &App) -> bool {
        let Some(session) = self.session(cx) else { return false };
        if session.tasks.is_empty() && self.cards.is_empty() {
            return false;
        }
        let meta = |key: &str| changes.sessions.get(key).is_some_and(|change| change.meta);
        changes.permissions_changed
            || changes.elicitations_changed
            || meta(&self.key)
            || session.tasks.iter().filter_map(TaskInfo::chat_key).any(|key| meta(&key))
    }

    fn update_tasks(&mut self, cx: &mut Context<Self>) {
        if let Some(first_turn) = self.group_tasks(cx) {
            self.sync_rows(first_turn, cx);
        }
        for row in 0..self.rows.len() {
            if matches!(self.rows[row], Row::Tasks(_)) {
                self.remeasure(row, cx);
            }
        }
    }

    /// Hands every turn's card its tasks. Returns the first turn whose tasks changed.
    fn group_tasks(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        let session = self.session(cx)?;
        let grouped = tasks_by_turn(&self.turns, &session.items, &session.tasks);
        let turns = grouped.len().max(self.turn_tasks.len());
        let tasks_of = |list: &[Vec<String>], ix: usize| list.get(ix).filter(|ids| !ids.is_empty()).cloned();
        let first = (0..turns).find(|&ix| tasks_of(&grouped, ix) != tasks_of(&self.turn_tasks, ix));

        let shown = |key: &str| self.turns.iter().zip(&grouped).any(|(turn, ids)| turn.key == key && !ids.is_empty());
        let gone: Vec<String> = self.cards.keys().filter(|key| !shown(key)).cloned().collect();
        for key in gone {
            self.cards.remove(&key);
        }
        for (turn, ids) in self.turns.iter().zip(&grouped).filter(|(_, ids)| !ids.is_empty()) {
            if let Some((card, _)) = self.cards.get(&turn.key) {
                card.update(cx, |card, cx| card.set_tasks(ids.clone(), cx));
                continue;
            }
            let (store, key, ids) = (self.store.clone(), self.key.clone(), ids.clone());
            let card = cx.new(|cx| TaskCard::new(store, key, ids, cx));
            let turn_key = turn.key.clone();
            let resized = cx.subscribe(&card, move |this, _, event, cx| {
                if let CardEvent::OpenDiff(doc) = event {
                    return cx.emit(OpenDiff(doc.clone(), None));
                }
                let turn = this.turns.iter().position(|turn| turn.key == turn_key);
                let row = turn.and_then(|turn| this.rows.iter().position(|&row| row == Row::Tasks(turn)));
                if let Some(row) = row {
                    this.remeasure(row, cx);
                }
            });
            self.cards.insert(turn.key.clone(), (card, resized));
        }
        self.turn_tasks = grouped;
        first
    }

    fn item_markdown(item: &ChatItem) -> Option<&str> {
        match item {
            ChatItem::Compaction { summary, .. } => Some(summary.as_str()),
            other => other.text(),
        }
    }

    /// Hands what an item's text gained to its parsed markdown.
    fn sync_text(&mut self, ix: usize, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let text = store.read(cx).state.session(&self.key).and_then(|s| Self::item_markdown(s.items.get(ix)?));
        let (Some(text), Some(parsed)) = (text, self.texts.get_mut(&ix)) else { return };
        // Agents only ever append to a text.
        let added = text.get(parsed.len..).unwrap_or_default().to_owned();
        parsed.len += added.len();
        if !added.is_empty() {
            parsed.state.update(cx, |state, cx| state.push_str(&added, cx));
        }
    }

    /// The parsed markdown of an item, made the first time.
    fn text(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<Entity<TextViewState>> {
        if !self.texts.contains_key(&ix) {
            let text = Self::item_markdown(self.session(cx)?.items.get(ix)?)?.to_owned();
            let state = cx.new(|cx| TextViewState::markdown(&text, cx));
            self.texts.insert(ix, Markdown { state, len: text.len() });
        }
        self.texts.get(&ix).map(|parsed| parsed.state.clone())
    }

    /// Whether the parsed markdown of an item covers its whole text. Long texts are parsed in the background.
    fn is_parsed(&self, ix: usize, cx: &App) -> bool {
        self.texts.get(&ix).is_none_or(|text| text.state.read(cx).rendered_text().source().len() >= text.len)
    }

    /// Has rows measured again that were laid out before their text was parsed.
    fn remeasure_parsed(&mut self, cx: &mut Context<Self>) {
        let parsed: Vec<usize> = self.unparsed.keys().copied().filter(|&ix| self.is_parsed(ix, cx)).collect();
        for ix in parsed {
            self.unparsed.remove(&ix);
            if let Some(row) = self.rows.iter().rposition(|&row| self.shown_item(row) == Some(ix)) {
                self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(row..row + 1, cx));
            }
        }
    }

    /// Watches an asynchronously loading local image for item `ix` so its row remeasures once ready.
    fn watch_image(
        &mut self,
        ix: usize,
        state: Option<Entity<TextViewState>>,
        key: LocalImageKey,
        cx: &mut Context<Self>,
    ) {
        let entry = self.pending_images.entry(ix).or_insert_with(|| (Vec::new(), None));
        if entry.1.is_none()
            && let Some(state) = state
        {
            entry.1 = Some(cx.observe(&state, |_, _, cx| cx.notify()));
        }
        // Rows ask again in every frame until the image is there: a redraw for each would never end.
        if !entry.0.contains(&key) {
            entry.0.push(key);
            cx.notify();
        }
    }

    /// Remeasures rows whose pending local images finished loading (or failed), keeping scroll anchored.
    fn remeasure_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_images.is_empty() {
            return;
        }
        let mut ready = Vec::new();
        self.pending_images.retain(|&ix, (keys, _)| {
            let before = keys.len();
            keys.retain(|key| !chat_links::is_local_image_settled(key, window, cx));
            if keys.len() < before {
                ready.push(ix);
            }
            !keys.is_empty()
        });
        for ix in ready {
            if let Some(row) = self.rows.iter().rposition(|&row| self.shown_item(row) == Some(ix)) {
                self.heights.changed(row);
                self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(row..row + 1, cx));
            }
        }
    }

    /// Chat-aware markdown with local images, safe remote image links, file links, and wide tables.
    fn chat_markdown(
        &self,
        ix: usize,
        state: &Entity<TextViewState>,
        body: f32,
        cwd: &str,
        cx: &Context<Self>,
    ) -> TextView {
        let weak_open = cx.weak_entity();
        let on_open: OpenFile = Arc::new(move |doc, place, cx| {
            let _ = weak_open.update(cx, |_, cx| cx.emit(OpenDiff(doc, place)));
        });
        let weak_img = cx.weak_entity();
        let observed = state.clone();
        let on_pending: ImagePending = Arc::new(move |key, cx| {
            let _ = weak_img.update(cx, |this, cx| this.watch_image(ix, Some(observed.clone()), key, cx));
        });
        chat_markdown_view(state, body, cwd, ix, on_open, Some(on_pending), cx)
    }

    fn is_running(&self, turn: usize) -> bool {
        self.running && turn + 1 == self.turns.len()
    }

    /// A process follows its turn (open while running) until the user toggles it.
    fn is_open(&self, turn: usize) -> bool {
        self.open_turns.get(&self.turns[turn].key).copied().unwrap_or(self.is_running(turn))
    }

    /// Replaces the rows that changed from this turn on.
    fn sync_rows(&mut self, first_turn: usize, cx: &mut Context<Self>) {
        let start = self.rows.partition_point(|row| row.turn() < first_turn);
        let turns = self.turns.iter().enumerate().skip(first_turn);
        let has_tasks = |ix: usize| self.turn_tasks.get(ix).is_some_and(|ids| !ids.is_empty());
        let (pending_count, blocking) = self.pending_counts(cx);
        let mut new: Vec<Row> = turns
            .flat_map(|(ix, turn)| {
                let running = self.is_running(ix);
                turn_rows(ix, turn, running, self.is_open(ix), has_tasks(ix), running && blocking)
            })
            .collect();
        if pending_count > 0 {
            new.push(Row::Pending);
        }
        let Some((old, new_part)) = difference(&self.rows[start..], &new) else { return };
        let (old, count) = (start + old.start..start + old.end, new_part.len());
        self.rows.splice(old.clone(), new[new_part].iter().copied());
        self.heights.splice(old.clone(), count);
        let after = old.start + count;
        if after < self.rows.len() {
            self.heights.changed(after);
        }
        self.scroller.update(cx, |scroller, cx| scroller.splice(old, count, cx));
        cx.notify();
    }

    fn toggle_process(&mut self, turn: usize, cx: &mut Context<Self>) {
        let open = !self.is_open(turn);
        self.open_turns.insert(self.turns[turn].key.clone(), open);
        self.sync_rows(turn, cx);
    }

    /// The transcript item a row shows, if it is one the search finds.
    fn row_item(&self, row: Row) -> Option<usize> {
        match row {
            Row::User(turn) => self.turns[turn].user,
            Row::Answer(turn) => self.turns[turn].answer,
            Row::Reply(_, item) | Row::Step(_, item) | Row::Note(_, item) | Row::Image(_, item) => Some(item),
            _ => None,
        }
    }

    /// Scrolls to a message and highlights it for a moment. Opens the process only if the hit is hidden inside it.
    pub fn reveal(&mut self, id: &str, cx: &mut Context<Self>) {
        let item = self.session(cx).and_then(|s| s.items.iter().position(|item| item.id() == Some(id)));
        let Some(item) = item else { return };
        if let Some(turn) = self.turns.iter().position(|turn| turn.process.contains(&item))
            && !self.is_open(turn)
            && !self.rows.iter().any(|&row| self.row_item(row) == Some(item))
        {
            self.toggle_process(turn, cx);
        }
        let Some(row) = self.rows.iter().position(|&row| self.row_item(row) == Some(item)) else { return };
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_item(row, cx));
        let ended = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH).await;
            let _ = this.update(cx, |this, cx| {
                this.flash = None;
                cx.notify();
            });
        });
        self.flash = Some((item, ended));
        cx.notify();
    }

    fn remeasure(&mut self, row: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(row..row + 1, cx));
        cx.notify();
    }

    // ---- the scrollbar ----

    /// Like [`Self::row_item`], with the rows a search doesn't lead to.
    fn shown_item(&self, row: Row) -> Option<usize> {
        match row {
            Row::Marker(_, item) | Row::Notice(_, item) => Some(item),
            _ => self.row_item(row),
        }
    }

    /// Reads some of the rows whose height isn't known yet. Returns whether that was all.
    fn estimate(&self, cx: &App) -> bool {
        let Some(session) = self.session(cx) else { return true };
        self.heights.estimate(|ix| {
            let &row = self.rows.get(ix)?;
            let item = self.shown_item(row);
            let at = RowContext {
                first: ix == 0,
                before_step: matches!(self.rows.get(ix + 1), Some(Row::Step(..))),
                after_note: ix > 0
                    && matches!(self.rows.get(ix - 1), Some(Row::Note(pt, _)) if *pt == row.turn())
                    && matches!(row, Row::Note(..) | Row::Answer(_)),
                open: item.is_some_and(|item| self.open_items.get(&item) == Some(&true)),
                tasks: self.turn_tasks.get(row.turn()).map_or(0, Vec::len),
            };
            Some((row, item.and_then(|item| session.items.get(item)), at))
        })
    }

    /// Goes on with [`Self::estimate`] a bit at a time, so that a long conversation holds nothing up.
    fn keep_estimating(&mut self, cx: &mut Context<Self>) {
        if self.estimating.is_some() {
            return;
        }
        self.estimating = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ESTIMATE_PAUSE).await;
                let done = this.update(cx, |this, cx| {
                    let done = this.estimate(cx);
                    if done {
                        this.estimating = None;
                        cx.notify();
                    }
                    done
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    // ---- composer ----

    /// Runs before the input, which commits marked text on Escape.
    fn before_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        self.escape_composing = self.composer.update(cx, |composer, cx| composer.is_composing(window, cx));
    }

    fn on_escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        if self.running && !self.escape_composing {
            self.store.update(cx, |store, cx| store.cancel(&self.key, cx));
        } else {
            cx.propagate();
        }
    }

    // ---- for the benchmarks ----

    /// The last turn's answer as currently parsed, i.e. what the next frame paints.
    pub fn painted_answer_len(&self, cx: &App) -> usize {
        let answer = self.turns.last().and_then(|turn| self.texts.get(&turn.answer?));
        answer.map_or(0, |text| text.state.read(cx).rendered_text().source().len())
    }

    /// The row at the top of the viewport.
    pub fn top_row(&self, cx: &App) -> usize {
        self.scroller.read(cx).logical_scroll_top().item_ix
    }

    // ---- rows ----

    fn render_row(&mut self, row_ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(&row) = self.rows.get(row_ix) else { return Empty.into_any_element() };
        let store = self.store.clone();
        let mut complete = true;
        let element = {
            // Markdown is made before the session is borrowed for the rest of the row.
            let text = match row {
                Row::Answer(t) => self.turns[t].answer.and_then(|ix| self.text(ix, cx)),
                Row::Reply(_, ix) | Row::Note(_, ix) => self.text(ix, cx),
                Row::Step(t, ix) if self.is_note(ix, cx) || self.is_open_thought(t, ix, cx) => self.text(ix, cx),
                Row::User(t) if self.is_brief(self.turns[t].start, cx) => self.text(self.turns[t].start, cx),
                Row::Marker(_, ix) if self.open_items.get(&ix) == Some(&true) => self.text(ix, cx),
                _ => None,
            };
            if let (Some(state), Some(ix)) = (&text, self.shown_item(row))
                && !self.is_parsed(ix, cx)
            {
                complete = false;
                self.unparsed.entry(ix).or_insert_with(|| cx.observe(state, |_, _, cx| cx.notify()));
            }
            let t_tok = tokens(cx);
            let Some(session) = store.read(cx).state.session(&self.key) else { return Empty.into_any_element() };
            let cwd = session.cwd.clone();
            match row {
                Row::User(t) => {
                    let ix = self.turns[t].start;
                    session.items.get(ix).map(|item| self.render_user(ix, item, text, &cwd, cx))
                }
                Row::Marker(_, ix) => session.items.get(ix).map(|item| self.render_marker(row_ix, ix, item, text, &cwd, cx)),
                Row::ProcessHead(t) => Some(self.render_process_head(t, session, cx)),
                Row::Step(t, ix) => session.items.get(ix).map(|item| {
                    let live = self.is_running(t) && self.turns[t].answer.is_none() && self.turns[t].process.last() == Some(&ix);
                    let step = match (item, text) {
                        (ChatItem::Assistant { .. }, Some(text)) => {
                            self.chat_markdown(ix, &text, 13.5, &cwd, cx).text_color(t_tok.text_2).into_any_element()
                        }
                        (_, thought_md) => self.render_step(row_ix, ix, item, live, &cwd, thought_md, cx),
                    };
                    let prev_is_step = row_ix > 0 && matches!(self.rows.get(row_ix - 1), Some(Row::Step(pt, _)) if *pt == t);
                    let next_is_step = matches!(self.rows.get(row_ix + 1), Some(Row::Step(nt, _)) if *nt == t);
                    div()
                        .when(!prev_is_step, |d| d.mt(px(6.)))
                        .when(!next_is_step, |d| d.mb(px(2.)))
                        .ml(px(7.))
                        .pl(px(16.))
                        .border_l_2()
                        .border_color(t_tok.border)
                        .when(prev_is_step, |d| d.pt(px(6.)))
                        .child(step)
                        .into_any_element()
                }),
                Row::Note(_, ix) => text.map(|text| {
                    v_flex().w_full().child(self.chat_markdown(ix, &text, 15., &cwd, cx).font_weight(FontWeight::NORMAL)).into_any_element()
                }),
                Row::Image(_, ix) => session.items.get(ix).map(|item| {
                    let images = self.images.entry(ix).or_insert_with(|| Rc::new(tool_images(item)));
                    v_flex()
                        .w_full()
                        .children(images.iter().map(|(image, label)| render_image(image.as_ref(), label, cx)))
                        .into_any_element()
                }),
                Row::Tasks(t) => self.cards.get(&self.turns[t].key).map(|(card, _)| card.clone().into_any_element()),
                Row::Reply(_, ix) => text.map(|text| self.render_answer(ix, &text, &cwd, false, cx)),
                Row::Answer(t) => self.turns[t]
                    .answer
                    .zip(text)
                    .map(|(ix, text)| self.render_answer(ix, &text, &cwd, t + 1 == self.turns.len() && !self.running, cx)),
                Row::Notice(_, ix) => session.items.get(ix).map(|item| self.render_notice(ix, item, cx)),
                Row::Typing(_) => Some(div().text_size(crate::theme::text(13.)).text_color(t_tok.muted).child(t!("Responding…")).into_any_element()),
                Row::Pending => Some(self.pending.clone().into_any_element()),
            }
        };
        let is_step = matches!(row, Row::Step(..));
        let after_note = row_ix > 0
            && matches!(self.rows.get(row_ix - 1), Some(Row::Note(pt, _)) if *pt == row.turn())
            && matches!(row, Row::Note(..) | Row::Answer(_));
        let flash = self.flash.as_ref().is_some_and(|(item, _)| self.row_item(row) == Some(*item));
        let soft = tokens(cx).accent_soft;
        let element = element.map(|element| {
            if !flash {
                return element;
            }
            let light = div().absolute().inset(px(-6.)).rounded(px(12.));
            let light = light.with_animation("message-flash", Animation::new(FLASH).with_max_fps(30.), move |light, delta| {
                // Stays for a while, then fades.
                light.bg(Hsla::from(soft).opacity(((1. - delta) / 0.3).min(1.)))
            });
            div().relative().w_full().child(light).child(element).into_any_element()
        });
        let column = div()
            .w_full()
            .max_w(px(COLUMN))
            .when(row_ix > 0 && !is_step, |d| if after_note { d.pt(rems(9. / 14.)) } else { d.pt(px(14.)) })
            .children(element);
        let heights = self.heights.clone();
        h_flex()
            .w_full()
            .justify_center()
            .child(column)
            .on_prepaint(move |bounds, _, _| heights.measured(row_ix, bounds.size.height, complete))
            .into_any_element()
    }

    /// An interim message of the agent among the steps.
    fn is_note(&self, ix: usize, cx: &App) -> bool {
        self.session(cx).is_some_and(|s| matches!(s.items.get(ix), Some(ChatItem::Assistant { .. })))
    }

    /// Whether step `ix` of turn `t` is an expanded (or live-streaming) thought.
    fn is_open_thought(&self, t: usize, ix: usize, cx: &App) -> bool {
        if !self.session(cx).is_some_and(|s| matches!(s.items.get(ix), Some(ChatItem::Thought { .. }))) {
            return false;
        }
        let live = self.is_running(t) && self.turns[t].answer.is_none() && self.turns[t].process.last() == Some(&ix);
        self.open_items.get(&ix).copied().unwrap_or(live)
    }

    fn is_brief(&self, ix: usize, cx: &App) -> bool {
        self.session(cx).is_some_and(|s| matches!(s.items.get(ix), Some(ChatItem::Brief { .. })))
    }

    fn render_user(
        &self,
        ix: usize,
        item: &ChatItem,
        brief_text: Option<Entity<TextViewState>>,
        cwd: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = tokens(cx);
        let file = |a: &Attachment| {
            let icon = if a.video == Some(true) {
                IconName::Film
            } else if a.image {
                IconName::Image
            } else {
                IconName::FileText
            };
            h_flex()
                .items_center()
                .max_w(px(240.))
                .gap(px(5.))
                .pl(px(8.))
                .pr(px(6.))
                .py(px(3.))
                .border_1()
                .border_color(t.border)
                .rounded(px(8.))
                .bg(t.surface_2)
                .text_size(text(12.5))
                .text_color(t.text_2)
                .child(Icon::new(icon).size(px(13.)).flex_none())
                .child(div().min_w_0().truncate().child(a.name.clone()))
        };
        match item {
            ChatItem::Brief { label, attachments, .. } => v_flex()
                .w_full()
                .px(px(14.))
                .py(px(12.))
                .rounded(px(14.))
                .border_1()
                .border_color(t.brand)
                .bg(t.brand_soft)
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(6.))
                        .mb(px(4.))
                        .text_size(text(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.brand)
                        .child(Icon::new(IconName::Workflow).size(px(14.)))
                        .child(label.clone()),
                )
                .children(brief_text.map(|md| self.chat_markdown(ix, &md, 14.5, cwd, cx)))
                .when(!attachments.is_empty(), |d| {
                    d.child(h_flex().flex_wrap().justify_start().gap(px(6.)).mt(px(8.)).children(attachments.iter().map(file)))
                })
                .into_any_element(),
            ChatItem::User { text, tag, attachments, .. } => {
                let group = SharedString::from(format!("user-{ix}"));
                let bubble = div()
                    .max_w(relative(0.78))
                    .px(px(16.))
                    .py(px(10.))
                    .rounded(px(20.))
                    .bg(t.surface_2)
                    .text_size(crate::theme::text(15.))
                    .line_height(relative(1.6))
                    .text_color(t.text)
                    .child(text.clone());
                v_flex()
                    .w_full()
                    .items_end()
                    .gap(px(4.))
                    .group(group.clone())
                    .children(tag.as_ref().map(|tag| div().text_size(crate::theme::text(12.)).text_color(t.muted).child(tag.clone())))
                    .when(!text.is_empty(), |d| d.child(bubble))
                    .when(!attachments.is_empty(), |d| {
                        d.child(h_flex().flex_wrap().justify_end().gap(px(6.)).children(attachments.iter().map(file)))
                    })
                    .child(
                        h_flex()
                            .h(px(26.))
                            .items_center()
                            .gap(px(4.))
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.))
                            .text_color(t.muted)
                            .child(Clipboard::new(("copy-user", ix)).small().tooltip(t!("Copy")).value(text.clone())),
                    )
                    .into_any_element()
            }
            _ => Empty.into_any_element(),
        }
    }

    fn render_marker(
        &self,
        row: usize,
        ix: usize,
        item: &ChatItem,
        summary_text: Option<Entity<TextViewState>>,
        cwd: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ChatItem::Compaction { status, summary, error, .. } = item else { return Empty.into_any_element() };
        let t = tokens(cx);
        let running = status == "in_progress";
        let failed = status == "failed";
        let label = match (status.as_str(), error) {
            ("in_progress", _) => t!("This chat is long, summarizing the earlier part…").into(),
            ("completed", _) => t!("This chat got long, so the earlier part was summarized").into(),
            ("cancelled", _) => t!("Summarizing was stopped").into(),
            (_, Some(error)) => t!("Couldn't summarize the earlier part: {error}", error),
            _ => t!("Couldn't summarize the earlier part").into(),
        };
        let can_open = !summary.trim().is_empty();
        let open = can_open && self.open_items.get(&ix) == Some(&true);
        let line = || div().flex_1().h(px(1.)).bg(t.border);
        let center = h_flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .text_size(text(12.5))
            .text_color(if failed { t.danger } else { t.muted })
            .child(if running {
                Spinner::new().xsmall().color(t.accent.into()).into_any_element()
            } else {
                Icon::new(IconName::Layers).size(px(13.)).into_any_element()
            })
            .child(label)
            .when(can_open, |d| {
                d.child(Icon::new(if open { IconName::ChevronUp } else { IconName::ChevronDown }).size(px(13.)))
            });
        let head = h_flex()
            .id(("marker", ix))
            .w_full()
            .items_center()
            .gap(px(10.))
            .py(px(4.))
            .when(can_open, |d| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(t.text_2))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_item(row, ix, !open, cx)))
            })
            .child(line())
            .child(center)
            .child(line());
        v_flex()
            .w_full()
            .child(head)
            .when(open, |d| {
                d.children(summary_text.map(|md| {
                    div()
                        .mt(px(6.))
                        .mb(px(2.))
                        .px(px(14.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface_2)
                        .text_color(t.text_2)
                        .child(self.chat_markdown(ix, &md, 13.5, cwd, cx))
                }))
            })
            .into_any_element()
    }

    fn render_process_head(&self, t_ix: usize, session: &Session, cx: &Context<Self>) -> AnyElement {
        let turn = &self.turns[t_ix];
        let (running, open) = (self.is_running(t_ix), self.is_open(t_ix));
        let took = match turn.user_item(&session.items) {
            Some(ChatItem::User { duration_ms, .. } | ChatItem::Brief { duration_ms, .. }) => *duration_ms,
            _ => None,
        };
        let t = tokens(cx);
        let head = h_flex()
            .id(("process", t_ix))
            .items_center()
            .gap(px(8.))
            .py(px(3.))
            .text_size(text(14.))
            .text_color(t.muted)
            .hover(|s| s.text_color(t.text_2))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_process(t_ix, cx)));
        let head = match (running, &self.running_head) {
            (true, Some(running_head)) => head.child(running_head.clone()),
            _ => head.child(Icon::new(IconName::Atom).size(px(15.)).flex_none()).child(
                took.map_or_else(|| t!("Work steps").to_owned(), |ms| t!("Worked for {duration}", duration = duration_label(ms))),
            ),
        };
        h_flex().child(head.child(chevron(open))).into_any_element()
    }

    /// `live`: the agent is on this step right now.
    #[allow(clippy::too_many_arguments)]
    fn render_step(
        &mut self,
        row: usize,
        ix: usize,
        item: &ChatItem,
        live: bool,
        cwd: &str,
        thought_md: Option<Entity<TextViewState>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = tokens(cx);
        let open = self.open_items.get(&ix).copied();
        match item {
            ChatItem::Tool { .. } => {
                let opened = (open == Some(true) && has_details(item)).then(|| {
                    let level = self.levels.get(&ix).copied().unwrap_or_default();
                    let shown = self.details.entry(ix).or_insert_with(|| Rc::new(details(item, level, cwd)));
                    (level, shown.clone())
                });
                tool_row(row, ix, item, opened, cwd, cx)
            }
            ChatItem::Thought { text, .. } => {
                let open = open.unwrap_or(live);
                let text = text.trim();
                let head = h_flex()
                    .id(("step", ix))
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .py(px(2.))
                    .text_size(crate::theme::text(14.))
                    .text_color(t.muted)
                    .hover(|s| s.text_color(t.text_2))
                    .cursor_pointer()
                    .child(Icon::new(IconName::Atom).size(px(15.)).flex_none())
                    .child(div().flex_none().text_color(t.text_2).child(if live { t!("Thinking") } else { t!("Thought") }))
                    .when(!open, |d| d.child(div().flex_1().min_w_0().truncate().child(format!("· {}", thought_line(text)))))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_item(row, ix, !open, cx)));
                let body = || {
                    let content = match thought_md {
                        Some(md) => self
                            .chat_markdown(ix, &md, 13.5, cwd, cx)
                            .text_color(t.muted)
                            .list_style(StyleRefinement::default().text_color(t.muted).min_w(px(36.)).pr(px(8.)))
                            .into_any_element(),
                        None => div().child(text.to_owned()).into_any_element(),
                    };
                    let base = div()
                        .mt(px(6.))
                        .mb(px(4.))
                        .ml(px(7.))
                        .pl(px(16.))
                        .border_l_2()
                        .border_color(t.border)
                        .text_size(crate::theme::text(13.5))
                        .text_color(t.muted)
                        .child(content);
                    if live {
                        base.id(("thought-live", ix)).max_h(px(155.)).overflow_y_scroll().into_any_element()
                    } else {
                        base.into_any_element()
                    }
                };
                v_flex().w_full().child(head).when(open, |d| d.child(body())).into_any_element()
            }
            ChatItem::Plan { entries, .. } => {
                let done = entries.iter().filter(|e| e.status == "completed").count();
                v_flex()
                    .w_full()
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(t.border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(text(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted)
                            .child(Icon::new(IconName::ListChecks).size(px(15.)))
                            .child(t!("Plan"))
                            .child(format!("{done}/{}", entries.len())),
                    )
                    .child(render_plan_entries(entries, cx))
                    .into_any_element()
            }
            _ => Empty.into_any_element(),
        }
    }

    fn render_answer(&self, ix: usize, text: &Entity<TextViewState>, cwd: &str, keep_footer: bool, cx: &Context<Self>) -> AnyElement {
        let t = tokens(cx);
        let (store, key) = (self.store.clone(), self.key.clone());
        let source = move |_: &mut Window, cx: &mut App| {
            let session = store.read(cx).state.session(&key);
            session.and_then(|s| s.items.get(ix)?.text()).unwrap_or_default().to_owned().into()
        };
        let group = SharedString::from(format!("ans-{ix}"));
        let footer = h_flex()
            .mt(px(8.))
            .ml(px(-4.))
            .h(px(26.))
            .items_center()
            .gap(px(4.))
            .text_color(t.muted)
            .when(!keep_footer, |d| d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)))
            .child(
                div()
                    .id(("copy-wrap", ix))
                    .opacity(0.6)
                    .hover(|s| s.opacity(1.))
                    .child(Clipboard::new(("copy", ix)).small().tooltip(t!("Copy")).value_fn(source)),
            );
        v_flex()
            .w_full()
            .group(group)
            .child(self.chat_markdown(ix, text, 15., cwd, cx).font_weight(FontWeight::NORMAL))
            .child(footer)
            .into_any_element()
    }

    /// A notice may lead to another conversation.
    fn render_notice(&self, ix: usize, item: &ChatItem, cx: &Context<Self>) -> AnyElement {
        let ChatItem::Notice { text, tone, link, .. } = item else { return Empty.into_any_element() };
        let t = tokens(cx);
        let link = link.clone().map(|link| {
            div()
                .id(("notice-link", ix))
                .ml(px(8.))
                .text_color(t.accent)
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|s| s.underline())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |store, cx| store.activate(link.key.clone(), cx));
                }))
                .child(link.label)
        });
        let pill = h_flex()
            .flex_wrap()
            .items_center()
            .max_w_full()
            .px(px(12.))
            .py(px(3.))
            .text_size(crate::theme::text(12.))
            .map(|d| match tone {
                NoticeTone::Error => d.rounded(px(10.)).bg(t.danger_soft).text_color(t.danger),
                NoticeTone::Info => d.rounded(px(999.)).bg(t.surface_2).text_color(t.muted),
            })
            .child(div().min_w_0().child(text.clone()))
            .children(link);
        h_flex().w_full().justify_center().child(pill).into_any_element()
    }

    // ---- around the transcript ----

    fn render_empty(&self, session: &Session, window: &Window, cx: &App) -> Div {
        let top = px(28.) + window.viewport_size().height * 0.18;
        v_flex()
            .size_full()
            .overflow_hidden()
            .items_center()
            .px_6()
            .pt(top)
            .gap(px(18.))
            .text_center()
            .line_height(relative(1.6))
            .child(div().text_size(text(24.)).font_weight(FontWeight::SEMIBOLD).child(t!("What can I help with?")))
            .child(div().text_size(text(14.)).text_color(cx.theme().muted_foreground).child(session.cwd.clone()))
    }
}

impl ToolHost for ChatPane {
    fn toggle_item(&mut self, row: usize, item: usize, open: bool, cx: &mut Context<Self>) {
        self.open_items.insert(item, open);
        if !open {
            self.details.remove(&item);
            self.levels.remove(&item);
        }
        self.heights.changed(row);
        self.remeasure(row, cx);
    }

    fn show_more(&mut self, row: usize, item: usize, cx: &mut Context<Self>) {
        *self.levels.entry(item).or_default() += 1;
        self.details.remove(&item);
        self.heights.changed(row);
        self.remeasure(row, cx);
    }

    fn watch_tool_image(&mut self, _row: usize, item: usize, key: LocalImageKey, cx: &mut Context<Self>) {
        self.watch_image(item, None, key, cx);
    }
}

impl Focusable for ChatPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl Render for ChatPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let composer = self.composer.clone();
        let pane = v_flex()
            .size_full()
            .bg(cx.theme().background)
            .capture_action(cx.listener(Self::before_escape))
            .on_action(cx.listener(Self::on_escape))
            .group(DROP_AREA)
            .on_drop(move |files: &ExternalPaths, _, cx| {
                composer.update(cx, |composer, cx| composer.attach(files.paths().iter().cloned(), cx));
            });
        let (this, store) = (cx.entity(), self.store.clone());
        let t = tokens(cx);
        let Some(session) = store.read(cx).state.session(&self.key) else { return pane };
        let transcript = if self.rows.is_empty() {
            self.render_empty(session, window, cx).into_any_element()
        } else {
            // `.pro-chat-panel .thread` when docked.
            let (top, side, bottom) = if self.docked { (16., 14., 12.) } else { (28., 28., 20.) };
            self.remeasure_parsed(cx);
            self.remeasure_images(window, cx);
            match self.heights.take_jump() {
                Some(Jump::To(offset)) => _ = self.scroller.update(cx, |s, cx| s.scroll_to_offset(offset, cx)),
                Some(Jump::End) => self.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx)),
                None => {}
            }
            self.heights.follow_fonts(window, &cx.theme().mono_font_family);
            let (pane, laid_out, scroller) = (this.clone(), self.heights.clone(), self.scroller.clone());
            // Around the list, so that the scrollbar shows what the list did in the same frame.
            let before = canvas(
                move |bounds, _, cx| {
                    let width = (bounds.size.width.as_f32() - 2. * side).min(COLUMN);
                    pane.update(cx, |pane, cx| {
                        pane.heights.set_width(width, (top, bottom));
                        if !pane.estimate(cx) {
                            pane.keep_estimating(cx);
                        }
                    });
                },
                |_, _, _, _| {},
            );
            let after = canvas(
                move |bounds, _, cx| laid_out.laid_out(bounds, scroller.read(cx).logical_scroll_top()),
                |_, _, _, _| {},
            );
            let list = MessageScroller::new("chat", self.scroller.clone(), move |ix, _, cx| {
                this.update(cx, |this, cx| this.render_row(ix, cx))
            })
            .with_list_style(StyleRefinement::default().pt(px(top)).pb(px(bottom)).px(px(side)))
            .with_row_style(StyleRefinement::default().pb(px(0.)))
            .scrollbar(false)
            .with_jump_button_label(t!("Scroll to bottom"))
            .with_jump_button_style(
                StyleRefinement::default()
                    .size(px(32.))
                    .bg(t.surface)
                    .border_color(t.border)
                    .text_color(t.text_2)
                    .shadow_md(),
            );
            div()
                .id("transcript")
                .relative()
                .size_full()
                .child(before.absolute().size_full())
                .child(list)
                .child(after.absolute().size_full())
                .vertical_scrollbar(&self.heights)
                .into_any_element()
        };
        pane.child(self.banners.clone())
            .child(self.folder_banners.clone())
            .child(div().flex_1().min_h_0().child(transcript))
            .child(self.composer.clone())
    }
}

/// Code block padding, font and line height (base px at 14 px rem). Keep in step with `chat_heights.rs`.
const CODE_PT: f32 = 12.;
const CODE_PB: f32 = 22.;
const CODE_PL: f32 = 14.;
const CODE_PR: f32 = 44.;
const CODE_FONT: f32 = 11.;
const CODE_LINE: f32 = 19.375;
const CODE_LANG_FONT: f32 = 11.;

/// First whitespace-separated word of a code fence's info string, lowercased.
fn code_lang(lang: Option<&str>) -> Option<SharedString> {
    let word = lang?.split_whitespace().next()?;
    (!word.is_empty()).then(|| SharedString::from(word.to_lowercase()))
}

/// Horizontal space before a code block nested in blockquotes or list items.
fn code_block_indent(source: &str, span_start: Option<usize>, body: Pixels) -> Pixels {
    let Some(start) = span_start.filter(|&start| start <= source.len()) else { return px(0.) };
    let line_start = source[..start].rfind('\n').map_or(0, |at| at + 1);
    let prefix = &source[line_start..start];
    let bq_levels = prefix.bytes().filter(|&b| b == b'>').count();
    let after_bq = prefix.rsplit('>').next().unwrap_or(prefix);
    let indent_spaces = after_bq.len() - after_bq.trim_start_matches(' ').len();
    let mut list_levels = 0usize;
    let is_list_marker = |line: &str| {
        let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
        match line.len() - rest.len() {
            0 => ["- ", "* ", "+ "].iter().any(|mark| line.starts_with(mark)),
            digits => digits < 10 && (rest.starts_with(". ") || rest.starts_with(") ")),
        }
    };
    let trimmed = after_bq.trim_start_matches(' ');
    if is_list_marker(trimmed) {
        return px(bq_levels as f32 * 15. + 36.);
    }
    let mut needed = indent_spaces;
    if needed > 0 {
        for raw in source[..line_start].lines().rev() {
            let line = raw.rsplit('>').next().unwrap_or(raw);
            let stripped = line.trim_start_matches(' ');
            if stripped.is_empty() {
                continue;
            }
            let line_indent = line.len() - stripped.len();
            if line_indent < needed && is_list_marker(stripped) {
                list_levels += 1;
                needed = line_indent;
                if needed == 0 {
                    break;
                }
            } else if line_indent == 0 {
                break;
            }
        }
    }
    px(bq_levels as f32 * 15.) + body * (1.4 * list_levels as f32)
}

struct CodeMeasureCache {
    code: SharedString,
    font: Font,
    font_size: u32,
    line_height: u32,
    wrap_width: u32,
    scale_factor: u32,
    height: Pixels,
}

#[cfg(test)]
type PaintedCodeLang = (SharedString, Bounds<Pixels>, Bounds<Pixels>);

#[cfg(test)]
thread_local! {
    static PAINTED_CODE_LANGS: std::cell::RefCell<Vec<PaintedCodeLang>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Paints a code block's language at the block's bottom-right corner from inside `code_block_actions`.
struct CodeLangLabel {
    lang: SharedString,
    code: SharedString,
    span_start: Option<usize>,
    state: Entity<TextViewState>,
    body: f32,
}

impl CodeLangLabel {
    fn new(lang: SharedString, code: SharedString, span_start: Option<usize>, state: Entity<TextViewState>, body: f32) -> Self {
        Self { lang, code, span_start, state, body }
    }
}

impl Element for CodeLangLabel {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name("code-lang".into()))
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(px(0.).into()),
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size();
        let code_style = window.text_style();
        let code_font = code_style.font();
        let code_font_size = code_style.font_size.to_pixels(rem);
        let code_line_height = window.pixel_snap(code_style.line_height.to_pixels(code_font_size.into(), rem));
        let (view_bounds, indent) = {
            let state = self.state.read(cx);
            let indent = code_block_indent(state.rendered_text().source(), self.span_start, text(self.body).to_pixels(rem));
            (state.bounds(), indent)
        };
        if view_bounds.size.width <= px(0.) {
            return;
        }
        let block_outer_width = (view_bounds.size.width - indent).max(px(1.));
        let wrap_width = (block_outer_width - px(2. + CODE_PL + CODE_PR)).max(px(1.));
        let key = (
            code_font_size.as_f32().to_bits(),
            code_line_height.as_f32().to_bits(),
            wrap_width.as_f32().to_bits(),
            window.scale_factor().to_bits(),
        );
        let inline_height = window.with_element_state::<Option<CodeMeasureCache>, _>(
            global_id.expect("CodeLangLabel has an element id"),
            |cached, window| {
                let cached = cached.flatten();
                if let Some(cache) = cached.as_ref().filter(|cache| {
                    cache.code == self.code
                        && cache.font == code_font
                        && (cache.font_size, cache.line_height, cache.wrap_width, cache.scale_factor) == key
                }) {
                    let height = cache.height;
                    return (height, cached);
                }
                let height = if self.code.is_empty() {
                    px(0.)
                } else {
                    let run = TextRun { len: self.code.len(), font: code_font.clone(), ..TextRun::default() };
                    window
                        .text_system()
                        .shape_text(self.code.clone(), code_font_size, &[run], Some(wrap_width), None)
                        .map(|lines| lines.iter().fold(px(0.), |sum, line| sum + line.size(code_line_height).height))
                        .unwrap_or(code_line_height)
                };
                (
                    height,
                    Some(CodeMeasureCache {
                        code: self.code.clone(),
                        font: code_font,
                        font_size: key.0,
                        line_height: key.1,
                        wrap_width: key.2,
                        scale_factor: key.3,
                        height,
                    }),
                )
            },
        );
        // `actions` sits `top_2()`/`right_2()` inside the code block's padding box.
        let inset = rems(0.5).to_pixels(rem);
        let block_inner_top = bounds.top() - inset;
        let block_inner_right = bounds.right() + inset;
        let pb = text(CODE_PB).to_pixels(rem);
        let block_inner_bottom = block_inner_top + px(CODE_PT) + inline_height + pb;

        let label_size = text(CODE_LANG_FONT).to_pixels(rem);
        let label_line_h = window.pixel_snap(label_size * 1.25);
        let label_run = TextRun {
            len: self.lang.len(),
            font: font(cx.theme().font_family.clone()),
            color: tokens(cx).muted.into(),
            ..TextRun::default()
        };
        let shaped = window.text_system().shape_line(self.lang.clone(), label_size, &[label_run], None);
        let margin_bottom = text(5.).to_pixels(rem);
        let label_right = bounds.right() - px(2.);
        let min_x = block_inner_right - block_outer_width + px(CODE_PL);
        let mut origin = point((label_right - shaped.width).max(min_x), block_inner_bottom - margin_bottom - label_line_h);
        // Empty streaming blocks have no code line yet: keep the label clear of the copy button.
        if origin.y < bounds.bottom() + px(2.) {
            origin = point(bounds.left() - shaped.width - px(6.), bounds.top() + (bounds.size.height - label_line_h) / 2.);
        }
        #[cfg(test)]
        PAINTED_CODE_LANGS.with(|painted| {
            painted.borrow_mut().push((self.lang.clone(), Bounds::new(origin, size(shaped.width, label_line_h)), bounds));
        });
        let _ = shaped.paint(origin, label_line_h, TextAlign::Left, None, window, cx);
    }
}

/// Selectable markdown whose links open in the system browser; other schemes are ignored.
pub fn markdown(state: &Entity<TextViewState>, body: f32, cx: &App) -> TextView {
    let view = TextView::new(state);
    let t = tokens(cx);
    let body_rems = text(body);
    let body_px = px(body * theme::font_scale(cx));
    let mut table_style = StyleRefinement::default()
        .bg(transparent_black())
        .rounded(px(0.))
        .text_size(body_rems);
    table_style.overflow.x = Some(Overflow::Scroll);
    let mut style = TextViewStyle::default()
        .paragraph_gap(rems(9. / 14.))
        .heading_font_size(|level, base| {
            base * match level {
                1 => 2.0,
                2 => 1.5,
                3 => 1.17,
                4 => 1.0,
                5 => 0.83,
                _ => 0.67,
            }
        })
        .code_block(
            StyleRefinement::default()
                .pt(px(CODE_PT))
                .pb(text(CODE_PB))
                .pl(px(CODE_PL))
                .pr(px(CODE_PR))
                .rounded(px(10.))
                // `.md code` is 0.88em of the block's 12.5 px, on lines of 1.55 of the block's own size.
                .text_size(text(CODE_FONT))
                .line_height(text(CODE_LINE)),
        )
        .table(table_style)
        .table_head(
            StyleRefinement::default()
                .bg(transparent_black())
                .text_color(t.text)
                .font_weight(FontWeight::BOLD),
        )
        .table_cell(StyleRefinement::default().px(px(10.)).py(px(5.)));
    style.heading_base_font_size = body_px;
    // Leave `style.highlight_theme` at its default (`HighlightTheme::default_light()`): `compat.rs`
    // checks `Arc::ptr_eq` against that static Arc and keeps `TextViewDefaults`'s active theme highlighter.

    let md_state = state.clone();
    view.style(style)
        .text_size(body_rems)
        .line_height(relative(1.75))
        .font_weight(FontWeight::NORMAL)
        .inline_code_style(
            StyleRefinement::default()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .bg(t.surface_2),
        )
        .blockquote_style(
            StyleRefinement::default()
                .border_l(px(3.))
                .border_color(t.border)
                .pl(px(12.))
                .text_color(t.muted),
        )
        .list_style(
            StyleRefinement::default()
                .text_color(t.text)
                .min_w(px(36.))
                .pr(px(8.)),
        )
        // Setting `code_block_actions` also suppresses TextView's built-in language label.
        .code_block_actions(move |block, _, cx| {
            let code = block.code();
            let lang = code_lang(block.lang().as_deref());
            let span_start = block.span.map(|span| span.start);
            let t = tokens(cx);
            div()
                .relative()
                .child(
                    div()
                        .opacity(0.6)
                        .text_color(t.muted)
                        .child(Clipboard::new("copy").small().tooltip(t!("Copy")).value(code.clone())),
                )
                .children(lang.map(|lang| CodeLangLabel::new(lang, code, span_start, md_state.clone(), body)))
        })
        .selectable(true)
        .on_link_click(|url, _, _, cx| {
            if ["https://", "http://", "mailto:"].iter().any(|scheme| url.starts_with(scheme)) {
                cx.open_url(url);
            }
        })
}

/// Chat-aware markdown: builds on [`markdown`] with safe local images, remote image links, and
/// file/line link handling relative to `cwd`. `item`: which item of the chat the text belongs to.
pub fn chat_markdown_view(
    state: &Entity<TextViewState>,
    body: f32,
    cwd: &str,
    item: usize,
    on_open: OpenFile,
    on_pending: Option<ImagePending>,
    cx: &App,
) -> TextView {
    let hooks = ChatMarkdownHooks {
        cwd: SharedString::from(cwd.to_owned()),
        width: state.read(cx).bounds().size.width.as_f32(),
        item,
        on_open: on_open.clone(),
        on_pending,
        max_width: COLUMN,
        max_height: MAX_IMAGE_HEIGHT,
    };
    let link_cwd = cwd.to_owned();
    markdown(state, body, cx)
        .markdown_extensions(chat_links::chat_markdown_extensions(hooks))
        .image_source(chat_links::local_image_source(cwd.to_owned(), item))
        .on_link_click(move |url, _, window, cx| {
            let on_open = on_open.clone();
            chat_links::activate_link(&link_cwd, url, move |doc, place, cx| on_open(doc, place, cx), window, cx);
        })
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
