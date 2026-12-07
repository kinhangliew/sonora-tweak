//! The page a search's "show all" opens: one kind of hit, a provider page at a time.
//!
//! The search page shows the best hits it ranked, at most a handful of each kind. This entity
//! keeps what the provider sends after that first answer, and the pages already read, so going
//! back a page costs no request.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Result;
use gpui::{Context, Entity, Task};
use music::{MusicApi, SearchPage};

use crate::search::{AlbumHit, ArtistHit, Hit, Kind, PlaylistHit};
use crate::{Io, Session, SessionEvent, join};

/// The pages of one kind of hit for one query, the page on show and what is left to read.
pub struct SearchMore {
    query: String,
    kind: Kind,
    /// Every page read so far, in the order the provider sent them.
    pages: Vec<Vec<Hit>>,
    /// The key of every hit already on a page, so a later page never repeats one.
    seen: HashSet<String>,
    /// The provider's token for the page after the last one read.
    next: Option<String>,
    /// The page on show, counting from one.
    page: usize,
    loading: bool,
    error: Option<String>,
    session: Entity<Session>,
    io: Io,
    task: Option<Task<()>>,
}

impl SearchMore {
    pub fn new(session: Entity<Session>, io: Io, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&session, |this, _, event, cx| {
            if let SessionEvent::SignedOut = event {
                this.forget();
                cx.notify();
            }
        })
        .detach();

        Self {
            query: String::new(),
            kind: Kind::Song,
            pages: Vec::new(),
            seen: HashSet::new(),
            next: None,
            page: 0,
            loading: false,
            error: None,
            session,
            io,
            task: None,
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The hits of the page on show, empty while the first one is on its way.
    pub fn rows(&self) -> &[Hit] {
        match self.page.checked_sub(1).and_then(|at| self.pages.get(at)) {
            Some(rows) => rows,
            None => &[],
        }
    }

    /// The page on show, counting from one, and zero while the first one is on its way.
    pub fn page(&self) -> usize {
        self.page
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether a page after this one is known to exist, either already read or still to fetch.
    pub fn can_next(&self) -> bool {
        self.page < self.pages.len() || self.next.is_some()
    }

    pub fn can_previous(&self) -> bool {
        self.page > 1
    }

    /// Opens the page for `query` and `kind`, reading its first page unless this page already
    /// holds that answer. Coming back from another page keeps where the reader was.
    pub fn open(&mut self, query: &str, kind: Kind, cx: &mut Context<Self>) {
        if query.trim().is_empty() {
            self.query.clear();
            self.kind = kind;
            self.forget();
            cx.notify();
            return;
        }
        if self.query == query && self.kind == kind && !self.pages.is_empty() {
            return;
        }
        self.query = query.to_owned();
        self.kind = kind;
        self.forget();
        self.load(None, cx);
    }

    /// Reads the pages again from the first, for a refresh.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            return;
        }
        self.forget();
        self.load(None, cx);
    }

    /// Moves to the page after this one, reading it when it has not been read yet.
    pub fn next_page(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        if self.page < self.pages.len() {
            self.page += 1;
            cx.notify();
            return;
        }
        let Some(cursor) = self.next.clone() else {
            return;
        };
        self.load(Some(cursor), cx);
    }

    /// Moves to the page before this one, which is already read.
    pub fn previous_page(&mut self, cx: &mut Context<Self>) {
        if self.page <= 1 || self.loading {
            return;
        }
        self.page -= 1;
        cx.notify();
    }

    fn forget(&mut self) {
        self.pages.clear();
        self.seen.clear();
        self.next = None;
        self.page = 0;
        self.error = None;
        self.task = None;
    }

    /// Reads one page: the first of the search when `cursor` is none, the one it points at
    /// otherwise.
    fn load(&mut self, cursor: Option<String>, cx: &mut Context<Self>) {
        let Some(client) = self.session.read(cx).browsing_client() else {
            self.loading = false;
            self.error = Some(String::new());
            cx.notify();
            return;
        };
        self.loading = true;
        self.error = None;
        cx.notify();

        let kind = self.kind;
        let query = self.query.clone();
        let io = self.io.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let found =
                join(io.spawn(async move { page(client, kind, &query, cursor).await })).await;

            this.update(cx, |this, cx| {
                this.loading = false;
                match found {
                    Ok((rows, next)) => {
                        // YouTube repeats a row across pages now and then, so a page keeps only
                        // what the pages before it did not already show.
                        let rows: Vec<Hit> = rows
                            .into_iter()
                            .filter(|hit| !this.seen.contains(&hit.key()))
                            .collect();
                        this.seen.extend(rows.iter().map(Hit::key));
                        this.pages.push(rows);
                        this.page = this.pages.len();
                        this.next = next;
                    }
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

/// One page of `kind` for `query`: the provider's rows as hits, and the token of the page after
/// them.
async fn page(
    client: Arc<dyn MusicApi>,
    kind: Kind,
    query: &str,
    cursor: Option<String>,
) -> Result<(Vec<Hit>, Option<String>)> {
    let cursor = cursor.as_deref();
    Ok(match kind {
        Kind::Song => {
            let found = client.search_tracks_page(query, cursor).await?;
            (
                found
                    .rows
                    .into_iter()
                    .map(|track| Hit::Song(Box::new(track)))
                    .collect(),
                found.next,
            )
        }
        Kind::Album => {
            let found: SearchPage<_> = client.search_albums_page(query, cursor).await?;
            (
                found
                    .rows
                    .into_iter()
                    .map(|album| {
                        Hit::Album(AlbumHit {
                            id: album.id,
                            name: album.name,
                            artists: album.artists,
                            artist_refs: album.artist_refs,
                            cover: album.cover,
                            year: album.year,
                        })
                    })
                    .collect(),
                found.next,
            )
        }
        Kind::Artist => {
            let found = client.search_artists_page(query, cursor).await?;
            (
                found
                    .rows
                    .into_iter()
                    .map(|artist| {
                        Hit::Artist(ArtistHit {
                            name: artist.name,
                            id: Some(artist.id),
                            cover: artist.cover,
                            saved: 0,
                        })
                    })
                    .collect(),
                found.next,
            )
        }
        Kind::Playlist => {
            let found = client.search_playlists_page(query, cursor).await?;
            (
                found
                    .rows
                    .into_iter()
                    .map(|list| {
                        Hit::Playlist(PlaylistHit {
                            id: list.id,
                            name: list.name,
                            owner: list.owner,
                            cover: list.cover,
                        })
                    })
                    .collect(),
                found.next,
            )
        }
        // A station belongs to no provider, so a search never pages through one.
        Kind::Station => (Vec::new(), None),
    })
}
