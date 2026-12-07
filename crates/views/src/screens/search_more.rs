//! The page a search's "show all" opens: one kind of hit for one query, a provider page at a
//! time. It lists the same cards the search page lists, with the same press and the same right
//! press menu, and reads the pages after the first only when the reader asks for them.

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, MouseDownEvent, Pixels,
    Point, Render, ScrollHandle, SharedString, WeakEntity, Window, div,
};
use i18n::t;
use router::SearchScope;
use state::{Hit, Kind, Playback, SearchMore, Sonora};
use ui::{
    Activate, ActiveTheme as _, Button, Card, Popup, Scrollbar, Scroller, SelectNext,
    SelectPrevious, Text, eyebrow, vacant,
};

use crate::chrome::{Chrome, Sides};
use crate::screens::search::{HitMenu, hit_card, hit_menu, noun, opens, press};
use crate::shared::menus::ItemMenu;
use crate::shared::tracks::{PlaybackStatus, playback_status};
use crate::shared::trouble;

/// How tall the band is where rows fade out as they scroll up under the heading.
const FADE: Pixels = gpui::px(12.);

pub(crate) struct SearchMoreView {
    more: Entity<SearchMore>,
    playback: Entity<Playback>,
    playback_status: PlaybackStatus,
    /// The scope the page was opened with. Only the releases scope offers a choice of kind.
    scope: SearchScope,
    /// The kind the releases scope lists, since a search finds both albums and playlists.
    releases: Kind,
    scrollbar: Entity<Scrollbar>,
    track_menu: ItemMenu,
    context_menu: Option<(HitMenu, Point<Pixels>)>,
    focus: FocusHandle,
    cursor: Option<usize>,
}

impl SearchMoreView {
    pub(crate) fn new(
        more: Entity<SearchMore>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = playback_status(&playback, cx);
        cx.observe(&playback, |this, playback, cx| {
            let current = playback_status(&playback, cx);
            if this.playback_status != current {
                this.playback_status = current;
                cx.notify();
            }
        })
        .detach();
        cx.observe(&more, |_, _, cx| cx.notify()).detach();
        let chrome = Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();
        let library = Sonora::global(cx).library.clone();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();

        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(me));

        Self {
            more,
            playback,
            playback_status: current,
            scope: SearchScope::Songs,
            releases: Kind::Album,
            scrollbar: cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(me)),
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            context_menu: None,
            focus: cx.focus_handle(),
            cursor: None,
        }
    }

    /// Opens the page for `query`, reading its first page unless that answer is already up.
    pub(crate) fn open(&mut self, query: &str, scope: SearchScope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.cursor = None;
        self.context_menu = None;
        self.ask(query, cx);
    }

    /// Reads the pages again from the first, for a refresh.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.more.update(cx, |more, cx| more.reload(cx));
        cx.notify();
    }

    /// Puts the keyboard on the page, so the arrow keys move through the rows.
    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn kind(&self) -> Kind {
        match self.scope {
            SearchScope::Songs => Kind::Song,
            SearchScope::Artists => Kind::Artist,
            SearchScope::Releases => self.releases,
        }
    }

    fn ask(&mut self, query: &str, cx: &mut Context<Self>) {
        let kind = self.kind();
        self.more.update(cx, |more, cx| more.open(query, kind, cx));
        cx.notify();
    }

    fn pick(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.kind() == kind {
            return;
        }
        self.releases = kind;
        self.cursor = None;
        let query = self.more.read(cx).query().to_owned();
        self.ask(&query, cx);
    }

    /// Whether `hit` is the song loaded in the player now, playing or paused.
    fn current(&self, hit: &Hit) -> bool {
        let Hit::Song(track) = hit else {
            return false;
        };
        track.id.is_some() && track.id == self.playback_status.0
    }

    fn move_by(&mut self, step: isize, cx: &mut Context<Self>) {
        let total = self.more.read(cx).rows().len();
        if total == 0 {
            return;
        }
        self.cursor = Some(match self.cursor {
            None if step > 0 => 0,
            None => total - 1,
            Some(at) => (at as isize + step).clamp(0, total as isize - 1) as usize,
        });
        cx.notify();
    }

    fn activate(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.cursor else {
            return;
        };
        let Some(hit) = self.more.read(cx).rows().get(at).cloned() else {
            return;
        };
        hit.remember(cx);
        press(&hit, &self.playback, cx);
        cx.notify();
    }

    /// The row of one hit, with what a press and a right press do to it.
    fn row(&self, hit: &Hit, at: usize, total: usize, me: &WeakEntity<Self>, cx: &App) -> Card {
        let chosen = self.cursor == Some(at);
        hit_card(hit, at, false, self.current(hit), cx)
            .when(opens(hit), |card| card.press(pressed(hit, me)))
            .when_some(HitMenu::of(hit, cx), |card, target| {
                card.menu(menu(target, me))
            })
            .chosen(chosen)
            .aria_position_in_set(at + 1)
            .aria_size_of_set(total)
            .when(chosen, |card| {
                card.aria_selected(true).aria_active_descendant()
            })
    }

    /// The heading: what the page lists, and for releases which of the two it lists.
    fn header(&self, gutter: Pixels, cx: &Context<Self>) -> AnyElement {
        let kind = self.kind();
        let query = self.more.read(cx).query().to_owned();
        let noun = noun(kind);
        let title = t!("search-more-title", kind = &noun, query = &query);
        let chips = match self.scope {
            SearchScope::Releases => Some(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("search-more-albums")
                            .label(t!("kind-album"))
                            .small()
                            .ghost()
                            .selected(kind == Kind::Album)
                            .on_click(cx.listener(|this, _, _, cx| this.pick(Kind::Album, cx))),
                    )
                    .child(
                        Button::new("search-more-playlists")
                            .label(t!("kind-playlist"))
                            .small()
                            .ghost()
                            .selected(kind == Kind::Playlist)
                            .on_click(cx.listener(|this, _, _, cx| this.pick(Kind::Playlist, cx))),
                    ),
            ),
            _ => None,
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(gutter)
            .child(
                div()
                    .id("search-more-heading")
                    .role(Role::Heading)
                    .aria_level(2)
                    .aria_label(title.clone())
                    .min_w_0()
                    .child(eyebrow(title, cx)),
            )
            .children(chips)
            .into_any_element()
    }

    /// The pager under the rows: one page back, where the reader is, one page on.
    fn pager(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let more = self.more.read(cx);
        let page = more.page();
        let can_previous = more.can_previous();
        let can_next = more.can_next();
        let loading = more.is_loading();
        let ended = !loading && page > 0 && !can_next;
        let label = match page {
            0 => SharedString::from(""),
            page => t!("search-more-page", page = page),
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap_3()
            .py_2()
            .child(
                Button::new("search-more-previous")
                    .label(t!("search-more-previous"))
                    .small()
                    .ghost()
                    .disabled(!can_previous)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more.update(cx, |more, cx| more.previous_page(cx));
                        this.cursor = None;
                        this.top(cx);
                    })),
            )
            .child(
                div()
                    .id("search-more-page")
                    .role(Role::Status)
                    .aria_label(label.clone())
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .child(
                Button::new("search-more-next")
                    .label(t!("search-more-next"))
                    .small()
                    .ghost()
                    .disabled(!can_next || loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more.update(cx, |more, cx| more.next_page(cx));
                        this.cursor = None;
                        this.top(cx);
                    })),
            )
            .when(ended, |this| {
                this.child(
                    div()
                        .text_size(theme.text(Text::Small))
                        .text_color(theme.muted_foreground)
                        .child(t!("search-more-end")),
                )
            })
            .into_any_element()
    }

    /// Puts the reader back at the top of the page, since another page starts there.
    fn top(&mut self, cx: &mut Context<Self>) {
        let scroll = self.scrollbar.read(cx).scroll().clone();
        scroll.set_offset(Point::new(Pixels::ZERO, Pixels::ZERO));
        cx.notify();
    }

    /// What the page shows instead of rows: a failure with a way to ask again, or a first page
    /// still on its way.
    fn notice(&self, gutter: Sides, cx: &Context<Self>) -> Option<AnyElement> {
        let more = self.more.read(cx);
        if let Some(reason) = more.error() {
            // A provider that names no reason has none to show, and the vacancy reads as being
            // offline instead, which is what a signed-out run is.
            let reason = reason.to_owned();
            let shown = (!reason.is_empty()).then_some(reason.as_str());
            return Some(
                trouble::lost(
                    "search-more-trouble",
                    t!("trouble-not-loaded"),
                    shown,
                    cx.listener(|this, _, _, cx| this.reload(cx)),
                    cx,
                )
                .flex_1()
                .min_h_0()
                .map(|this| gutter.pad(this))
                .into_any_element(),
            );
        }
        if more.is_loading() && more.rows().is_empty() {
            return Some(
                vacant(t!("search-more-loading"), cx)
                    .flex_1()
                    .map(|this| gutter.pad(this))
                    .into_any_element(),
            );
        }
        None
    }
}

impl Focusable for SearchMoreView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SearchMoreView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let pad = theme.metrics.inset;
        let gutter = Chrome::sides(pad, window, cx);
        let rows = self.more.read(cx).rows().to_vec();
        let total = rows.len();

        let context_menu = self.context_menu.clone().map(|(target, position)| {
            let menu = hit_menu(&target, &self.playback, &self.track_menu, cx);
            Popup::new(position, menu).on_close(cx.listener(|this, _, _, cx| {
                this.context_menu = None;
                cx.notify();
            }))
        });

        let me = cx.entity().downgrade();
        let list = div().flex().flex_col().gap_1().children(
            rows.iter()
                .enumerate()
                .map(|(at, hit)| self.row(hit, at, total, &me, cx).into_any_element()),
        );

        // The rows take every pixel the heading and the pager leave. A scroller left to size
        // itself takes its content's height instead, which pushes the pager off the page.
        let body = match self.notice(gutter, cx) {
            Some(notice) => notice,
            None => div()
                .flex_1()
                .min_h_0()
                .child(
                    Scroller::new("search-more", &self.scrollbar)
                        .top_inset(Chrome::sheet_corners(cx).top_right)
                        .fade_top(FADE)
                        .map(|this| gutter.pad(this))
                        .child(list),
                )
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .pt(pad)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_by(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_by(-1, cx)))
            .on_action(cx.listener(|this, _: &Activate, _, cx| this.activate(cx)))
            .child(self.header(pad, cx))
            .child(body)
            // The player bar floats over the foot of the page, so the pager gives it room.
            .child(div().pb(Chrome::track_bottom(cx)).child(self.pager(cx)))
            .when_some(context_menu, |this, menu| this.child(menu))
    }
}

/// What a press on the card of `hit` does, the row moving to the top of the search history.
fn pressed(
    hit: &Hit,
    me: &WeakEntity<SearchMoreView>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let me = me.clone();
    let hit = hit.clone();

    move |_, _, cx| {
        hit.remember(cx);
        me.update(cx, |this, cx| press(&hit, &this.playback, cx))
            .ok();
    }
}

fn menu(
    target: HitMenu,
    me: &WeakEntity<SearchMoreView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let me = me.clone();

    move |event: &MouseDownEvent, window, cx| {
        window.prevent_default();
        me.update(cx, |this, cx| {
            this.track_menu.reset(cx);
            this.context_menu = Some((target.clone(), event.position));
            cx.notify();
        })
        .ok();
    }
}
