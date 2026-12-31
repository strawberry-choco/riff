//! The collection context menu: the shared Play, Play Next, Add to Queue
//! and Shuffle rows the egui components crate gives every set-of-tracks
//! surface (entity rows, folder nodes, playlist and smart-list headers).
//! Each target resolves its ids at dispatch time, so a menu opened against a
//! listing acts on what the listing holds then.

use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use riff_backend::domain::messages::MenusKey;

use crate::bridge::UiModel;
use riff_gui_model::i18n::tr;

use super::{CollectionTarget, add_batch_to_queue, play_batch, play_next_batch, shuffle_batch};

/// Open the menu at the context event's page position.
pub fn open_collection_menu(model: Stored<UiModel>, target: CollectionTarget, at: Point<Points>) {
    let items = collection_menu_items(model, &target);
    drop(popup_menu_at(items, at));
}

/// The four shared rows, in the components crate's order. They carry no
/// shortcut labels: the track shortcuts act on the traversal's focused row,
/// while these items act on the collection the menu was opened over.
#[must_use]
pub fn collection_menu_items(model: Stored<UiModel>, target: &CollectionTarget) -> Vec<MenuItem> {
    let play = target.clone();
    let next = target.clone();
    let queue = target.clone();
    let shuffle = target.clone();
    vec![
        MenuItem::new(tr(MenusKey::ItemPlay)).on_select(move || {
            play_batch(
                model,
                model.with(|m| play.track_ids(&mut m.rt.session_views)),
            );
        }),
        MenuItem::new(tr(MenusKey::ItemPlayNext)).on_select(move || {
            let tracks = model.with(|m| next.track_ids(&mut m.rt.session_views));
            play_next_batch(model, &tracks);
        }),
        MenuItem::new(tr(MenusKey::ItemAddToQueue)).on_select(move || {
            add_batch_to_queue(
                model,
                model.with(|m| queue.track_ids(&mut m.rt.session_views)),
            );
        }),
        MenuItem::new(tr(MenusKey::ItemShuffle)).on_select(move || {
            shuffle_batch(
                model,
                model.with(|m| shuffle.track_ids(&mut m.rt.session_views)),
            );
        }),
    ]
}
