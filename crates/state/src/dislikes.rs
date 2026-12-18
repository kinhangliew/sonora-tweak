//! Tracks the listener disliked during this session, where the provider lets them dislike a
//! track. YouTube Music exposes no list of past dislikes, so this keeps only what the listener
//! marked since signing in, letting a second press take a dislike back.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{App, Context, Entity, Task};
use music::TrackId;
use music::features::Dislikes as Disliking;

use crate::library::Shelf;
use crate::{Io, Library, Outcome, Playback, Session, SessionEvent, Toasts, join};

pub struct Dislikes {
    session: Entity<Session>,
    library: Entity<Library>,
    playback: Entity<Playback>,
    io: Io,
    /// Tracks marked disliked during this session.
    ids: HashSet<TrackId>,
    /// Dislikes on their way to the provider.
    writes: Vec<Task<()>>,
    /// Tracks whose dislike request is in flight, so rapid clicks never race.
    pending: HashSet<TrackId>,
}

impl Dislikes {
    pub fn new(
        session: Entity<Session>,
        library: Entity<Library>,
        playback: Entity<Playback>,
        io: Io,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&session, |this, _, event, cx| match event {
            // Switching accounts or signing out drops the previous session's dislike state.
            SessionEvent::SignedIn | SessionEvent::SignedOut => {
                this.ids.clear();
                this.writes.clear();
                this.pending.clear();
                cx.notify();
            }
            SessionEvent::Reconnected | SessionEvent::WentOffline | SessionEvent::LocalChanged => {}
        })
        .detach();
        // Liking a track on the provider clears its dislike there, so drop it here too.
        cx.observe(&library, |this, library, cx| {
            let library = library.read(cx);
            let before = this.ids.len();
            this.ids.retain(|id| !library.saved(id));
            if this.ids.len() != before {
                cx.notify();
            }
        })
        .detach();

        Self {
            session,
            library,
            playback,
            io,
            ids: HashSet::new(),
            writes: Vec::new(),
            pending: HashSet::new(),
        }
    }

    /// Whether the listener can dislike `track`: a streaming track whose provider supports it.
    pub fn can_dislike(&self, track: &TrackId, cx: &App) -> bool {
        self.disliking(track, cx).is_some()
    }

    fn disliking(&self, track: &TrackId, cx: &App) -> Option<Arc<dyn Disliking>> {
        if track.is_local() || track.is_station() {
            return None;
        }
        self.session
            .read(cx)
            .features_of(Shelf::of_track(track))
            .get::<dyn Disliking>()
    }

    /// Whether the listener disliked `track` during this session.
    pub fn disliked(&self, track: &TrackId) -> bool {
        self.ids.contains(track)
    }

    /// Dislikes `track`, or takes the dislike back. Disliking the track currently playing skips
    /// to the next track and clears any local favorite state without sending an extra unlike.
    pub fn toggle(&mut self, track: &TrackId, cx: &mut Context<Self>) {
        let Some(client) = self.disliking(track, cx) else {
            return;
        };
        let Some(asked) = track.provider().map(str::to_owned) else {
            return;
        };
        if !self.pending.insert(track.clone()) {
            return;
        }
        let disliked = !self.ids.contains(track);
        self.flip(track, disliked, cx);

        if disliked
            && self
                .playback
                .read(cx)
                .track()
                .and_then(|current| current.id.as_ref())
                == Some(track)
        {
            self.playback
                .update(cx, |playback, cx| playback.next(cx));
        }

        let id = track.clone();
        let write = self
            .io
            .spawn(async move { client.set_disliked(&asked, disliked).await });
        self.writes.retain(|task| !task.is_ready());
        self.writes.push(cx.spawn(async move |this, cx| {
            let done = join(write).await;
            this.update(cx, |this, cx| {
                this.pending.remove(&id);
                match crate::settled(done, cx) {
                    Ok(()) => {
                        if disliked {
                            this.library
                                .update(cx, |library, cx| library.liked_elsewhere(&id, None, cx));
                        }
                        let key = match disliked {
                            true => "toast-disliked",
                            false => "toast-dislike-removed",
                        };
                        Toasts::show(Outcome::Done, key, cx);
                    }
                    Err(reason) => {
                        log::warn!("dislikes: cannot change a dislike: {reason}");
                        this.flip(&id, !disliked, cx);
                        Toasts::show(Outcome::Failed, "toast-dislike-failed", cx);
                    }
                }
            })
            .ok();
        }));
    }

    fn flip(&mut self, id: &TrackId, disliked: bool, cx: &mut Context<Self>) {
        match disliked {
            true => self.ids.insert(id.clone()),
            false => self.ids.remove(id),
        };
        cx.notify();
    }
}
