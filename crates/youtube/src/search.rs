//! Track search. It goes out signed out, as every search of this provider does, because YouTube
//! files each signed-in search in the account's search history and the app searches while the
//! query is still being typed.
//!
//! A search answers one page of about twenty rows and a continuation token for the page after
//! it, which `tracks_page` and its siblings follow. The page a hit's "show all" opens asks for
//! those later pages; the search page itself never does.

use std::time::Duration;

use anyhow::Result;
use music::SearchPage;
use serde_json::{Value, json};
use ytmusic::nav::Nav as _;
use ytmusic::{Client, Track, YtMusic, parse};

/// How long song results wait on the optional video search before going out without it.
const VIDEO_TIMEOUT: Duration = Duration::from_secs(5);

/// Songs first, then music videos, since YouTube Music indexes both and a video may be the only
/// upload of a track. A failed or slow video search leaves the songs standing.
pub async fn tracks(api: &YtMusic, query: &str) -> Result<Vec<Track>> {
    Ok(tracks_page(api, query, None).await?.rows)
}

/// One page of the songs `query` finds, and the token of the page after it. The first page
/// carries the music videos too; the pages after it are the songs shelf's own.
pub async fn tracks_page(
    api: &YtMusic,
    query: &str,
    cursor: Option<&str>,
) -> Result<SearchPage<Track>> {
    let Some(cursor) = cursor else {
        let (songs, videos) = tokio::join!(
            ask(api, Some(query), Some(ytmusic::search::SONGS), None),
            tokio::time::timeout(VIDEO_TIMEOUT, videos(api, query)),
        );
        let response = songs?;
        let mut rows = rows(&response, song);
        for video in videos.ok().and_then(Result::ok).unwrap_or_default() {
            if !rows.iter().any(|track| track.video_id == video.video_id) {
                rows.push(video);
            }
        }
        return Ok(SearchPage {
            next: next(&response),
            rows,
        });
    };

    let response = ask(api, None, Some(ytmusic::search::SONGS), Some(cursor)).await?;
    Ok(SearchPage {
        rows: rows(&response, song),
        next: next(&response),
    })
}

/// One page of the albums `query` finds, and the token of the page after it.
pub async fn albums_page(
    api: &YtMusic,
    query: &str,
    cursor: Option<&str>,
) -> Result<SearchPage<ytmusic::Album>> {
    let response = vertical(api, query, ytmusic::search::ALBUMS, cursor).await?;
    Ok(SearchPage {
        rows: rows(&response, parse::list_item_album),
        next: next(&response),
    })
}

/// One page of the playlists `query` finds, and the token of the page after it.
pub async fn playlists_page(
    api: &YtMusic,
    query: &str,
    cursor: Option<&str>,
) -> Result<SearchPage<ytmusic::Playlist>> {
    let response = vertical(api, query, ytmusic::search::PLAYLISTS, cursor).await?;
    Ok(SearchPage {
        rows: rows(&response, parse::list_item_playlist),
        next: next(&response),
    })
}

/// The first page of a shelf, or the page a cursor points at.
async fn vertical(api: &YtMusic, query: &str, params: &str, cursor: Option<&str>) -> Result<Value> {
    ask(api, Some(query), Some(params), cursor).await
}

/// Asks for a shelf's first page, or for the page a continuation token points at.
async fn ask(
    api: &YtMusic,
    query: Option<&str>,
    params: Option<&str>,
    cursor: Option<&str>,
) -> Result<Value> {
    let body = match cursor {
        Some(cursor) => json!({ "continuation": cursor }),
        None => json!({ "query": query.unwrap_or_default(), "params": params }),
    };
    api.execute_with("search", Client::Music, body, false).await
}

/// The rows of every shelf in a response, its first page and its continuations alike.
fn rows<T>(response: &Value, convert: impl FnMut(&Value) -> Option<T>) -> Vec<T> {
    parse::find_renderers(response, "musicShelfRenderer")
        .into_iter()
        .chain(parse::find_renderers(response, "musicShelfContinuation"))
        .flat_map(|shelf| shelf.items(&["contents"]))
        .filter_map(convert)
        .collect()
}

/// A song of a row, which a video upload of the same track may name instead.
fn song(item: &Value) -> Option<Track> {
    parse::list_item_track(item).filter(|track| track.video_id.is_some())
}

/// The token of the page after this one. YouTube Music carries it on the shelf while there is
/// one, and in a continuation row of the shelf's own contents once the shelf is the last.
fn next(response: &Value) -> Option<String> {
    parse::find_renderers(response, "musicShelfRenderer")
        .into_iter()
        .chain(parse::find_renderers(response, "musicShelfContinuation"))
        .find_map(parse::shelf_continuation)
        .or_else(|| {
            parse::find_renderers(response, "continuationItemRenderer")
                .into_iter()
                .find_map(|item| {
                    item.str_at(&["continuationEndpoint", "continuationCommand", "token"])
                        .map(str::to_owned)
                })
        })
}

async fn videos(api: &YtMusic, query: &str) -> Result<Vec<Track>> {
    let response = api
        .execute_with(
            "search",
            Client::Music,
            json!({ "query": query, "params": ytmusic::search::VIDEOS }),
            false,
        )
        .await?;
    Ok(parse::find_renderers(&response, "musicShelfRenderer")
        .into_iter()
        .flat_map(|shelf| shelf.items(&["contents"]))
        .filter_map(parse::list_item_track)
        .filter(|track| track.video_id.is_some())
        .collect())
}
